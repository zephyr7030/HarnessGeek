//! The root edition's daemon. It owns its canonical store under `/data/adb/harnessgeek`, is the
//! only Runtime host that store ever has and answers the frontend App, which only shows and
//! changes this daemon's state.

use crate::agent::tool_inputs::{WEB_SEARCH_OPERATION, WebSearchInput, WebSearchResult};
use crate::agent::{Agent, AgentEvents, backend::Backend};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::host::envelope::{PublicRequest, PublicResponse, ToolInput};
use crate::id::UuidV4 as RequestId;
use crate::tools::error::PublicError;
use crate::tools::schema as tool_schema;
use crate::{
    ModuleIdentity, ModuleObservation, build_identity,
    host::device_facts,
    host::link::server::{self as frontend, Handler, Pusher, error_payload},
    host::magisk::{MagiskHost, VERSION_CODE, observe_module},
    host::recycle::Recycle,
    host::reverse::ReverseFrontend,
    host::screen_overlay::ScreenOverlay,
    host::session_notifications::{NoticeQueue, grant_frontend_permission},
    host::update::Updater,
    host::wake_lock::WakeLock,
    platform::{helper::fixed_property, socket::connect_abstract, supervisor::write_startup_line},
    tools::{self, Tools},
};
use chrono::{SecondsFormat, Utc};
use common::{
    ACTIVE_DAEMON_WAKE_SOCKET, DAEMON_ALARM_WAKE, DAEMON_APP_WAKE, DAEMON_IDLE_EXIT, DAEMON_MAINTENANCE_DUE_PREFIX,
    DAEMON_NEXT_DUE_PREFIX, DAEMON_READY_LINE, DAEMON_WATCH_NETWORK_LINE, DaemonStart,
};
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs,
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, FileTypeExt, PermissionsExt},
            net::UnixDatagram,
        },
    },
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const APP_IDLE_PERIOD: Duration = Duration::from_secs(60);
const BACKGROUND_IDLE_PERIOD: Duration = Duration::from_secs(5);
const SCREENSHOT_WAKE_INTERVAL: Duration = Duration::from_secs(60 * 60);
const FRONTEND_SEARCH_TIMEOUT: Duration = Duration::from_secs(20);
const REVERSE_CONNECT_RETRY: Duration = Duration::from_millis(150);
const FRONTEND_BACKOFF_BASE_MS: u64 = 200;
const FRONTEND_BACKOFF_MAX_MS: u64 = 10_000;
const MODULE_OBSERVATION_RETRY: Duration = Duration::from_secs(5);
const FILE_EXPIRY_RETRY: Duration = Duration::from_secs(5 * 60);
/// The waits before another activation attempt after a failed one.
const ACTIVATION_DELAYS_SECONDS: [u64; 6] = [1, 2, 4, 8, 16, 30];

pub fn main(argument: Option<&str>) -> ExitCode {
    if argument == Some("--grant-frontend-notifications") {
        return match grant_frontend_permission(build_identity()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("harnessgeekd: cannot grant frontend notification permission: {}", error.reason);
                ExitCode::from(1)
            }
        };
    }
    match run() {
        Ok(()) => ExitCode::from(DAEMON_IDLE_EXIT),
        // The supervisor records only the exit code; the reason goes to the daemon's stderr log.
        Err(error) => {
            eprintln!("harnessgeekd: exiting: {:?} {}", error.code, error.reason);
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), ToolError> {
    let reason = std::env::args().nth(1).map_or(Ok(DaemonStart::Boot), |argument| {
        DaemonStart::from_argument(&argument).ok_or_else(|| ToolError::invalid("invalid daemon startup reason"))
    })?;
    eprintln!("harnessgeekd: starting ({})", reason.argument());
    let handoff = Arc::new(Daemon::discover()?).run(reason)?;
    if let Some(due) = handoff.next_due {
        write_startup_line(&format!("{DAEMON_NEXT_DUE_PREFIX}{due}"))?;
    }
    if handoff.watch_network {
        write_startup_line(DAEMON_WATCH_NETWORK_LINE)?;
    }
    Ok(())
}

struct IdleHandoff {
    next_due: Option<i64>,
    watch_network: bool,
}

struct Daemon {
    identity: ModuleIdentity,
    module_root: PathBuf,
    base: PathBuf,
    sdk_int: u32,
    recycle: Arc<Recycle>,
    alarm: Arc<crate::platform::supervisor::AlarmDelivery>,
    host: Mutex<HostSlot>,
    frontend_connected: AtomicBool,
    frontend_backoff: Mutex<FrontendConnectBackoff>,
    pusher: Arc<Pusher>,
    overlay: OnceLock<Arc<ScreenOverlay>>,
    agent: OnceLock<Arc<Agent>>,
    update: OnceLock<Arc<Updater>>,
}

#[derive(Default)]
struct FrontendConnectBackoff {
    failures: u32,
    retry_at: Option<Instant>,
}

impl FrontendConnectBackoff {
    fn reset(&mut self) {
        self.failures = 0;
        self.retry_at = None;
    }

    fn record_failure(&mut self) {
        let shift = self.failures.min(6);
        let delay_ms = (FRONTEND_BACKOFF_BASE_MS << shift).min(FRONTEND_BACKOFF_MAX_MS);
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(Instant::now() + Duration::from_millis(delay_ms));
    }
}

struct HostSlot {
    host: Option<MagiskHost>,
    observation: Option<ModuleObservation>,
    failure: Option<ToolError>,
    failures: usize,
    retry_at: Instant,
    observation_retry_at: Option<Instant>,
    resetting: bool,
}

impl Daemon {
    fn discover() -> Result<Self, ToolError> {
        let executable =
            fs::canonicalize(std::env::current_exe().map_err(|_| io_error("cannot resolve daemon executable"))?)
                .map_err(|_| io_error("cannot canonicalize daemon executable"))?;
        let module_root = executable
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| io_error("daemon is outside a module root"))?
            .to_path_buf();
        let identity = build_identity();
        if executable != module_root.join("bin").join("harnessgeekd")
            || module_root.file_name().and_then(|value| value.to_str()) != Some(identity.module_id)
        {
            return Err(ToolError::new(
                ErrorCode::PermissionDenied,
                "daemon executable is outside its fixed module identity",
            ));
        }
        let sdk_int = fixed_property("ro.build.version.sdk")?
            .parse()
            .ok()
            .filter(|value| (33..=37).contains(value))
            .ok_or_else(|| ToolError::new(ErrorCode::CapabilityUnavailable, "device SDK has no fixed helper"))?;
        let base = identity.state_base();
        initialize_store(&base)?;
        let recycle = Arc::new(Recycle::default());
        let pusher = Arc::new(Pusher::with_lifecycle(Arc::clone(&recycle)));
        Ok(Self {
            identity,
            module_root,
            base,
            sdk_int,
            alarm: Arc::new(crate::platform::supervisor::AlarmDelivery::new({
                let recycle = Arc::clone(&recycle);
                Box::new(move || recycle.changed())
            })),
            recycle,
            host: Mutex::new(HostSlot {
                host: None,
                observation: None,
                failure: None,
                failures: 0,
                retry_at: Instant::now(),
                observation_retry_at: None,
                resetting: false,
            }),
            frontend_connected: AtomicBool::new(false),
            frontend_backoff: Mutex::new(FrontendConnectBackoff::default()),
            pusher,
            overlay: OnceLock::new(),
            agent: OnceLock::new(),
            update: OnceLock::new(),
        })
    }

    fn run(self: Arc<Self>, reason: DaemonStart) -> Result<IdleHandoff, ToolError> {
        if reason == DaemonStart::Wake {
            self.pusher.app_woke();
        }
        let mut app_wake = Some(self.bind_wake_socket()?);
        watch_modules(&self.module_root, Arc::clone(&self.recycle))?;
        let mut wake_lock = WakeLock::new(self.identity);
        let daemon = Arc::downgrade(&self);
        let frontend = Arc::new(ReverseFrontend::new(self.identity, Arc::clone(&self.pusher)));
        let overlay = Arc::new(ScreenOverlay::new(Arc::clone(&self.pusher), Arc::clone(&frontend)));
        let _ = self.overlay.set(Arc::clone(&overlay));
        let notices = NoticeQueue::start(Arc::clone(&frontend), self.identity, move |notice| {
            let Some(daemon) = daemon.upgrade() else {
                return Ok(false);
            };
            match daemon.agent.get() {
                Some(agent) => agent.permits_notice(notice),
                None => Ok(false),
            }
        });
        let backend = Backend::new(
            {
                let daemon = Arc::downgrade(&self);
                move || {
                    daemon
                        .upgrade()
                        .ok_or_else(|| ToolError::new(ErrorCode::InternalError, "the daemon has ended"))?
                        .tools()
                }
            },
            move |input| browser_search(&frontend, input),
        );
        let agent = Agent::new(
            &self.base,
            &self.module_root,
            env!("CARGO_PKG_VERSION"),
            backend,
            device_facts::fixed,
            device_facts::turn,
            AgentEvents {
                emit: {
                    let pusher = Arc::clone(&self.pusher);
                    Box::new(move |session, seq, event, payload| {
                        if matches!(event, "sessions_changed" | "session_blobs_changed" | "settings_changed")
                            || (event == "record" && payload["body"]["kind"] == "tool_result")
                        {
                            pusher.lifecycle_changed();
                        }
                        pusher.push(session, seq, event, payload);
                    })
                },
                notify: Box::new(move |notice| notices.enqueue(notice)),
                activity_changed: {
                    let pusher = Arc::clone(&self.pusher);
                    Box::new(move || pusher.lifecycle_changed())
                },
                screen_overlay: {
                    let overlay = Arc::clone(&overlay);
                    Box::new(move |payload| overlay.update(payload))
                },
            },
        )?;
        let _ = self.agent.set(Arc::clone(&agent));
        let updated = Arc::downgrade(&self);
        let _ = self.update.set(Updater::new(
            &self.module_root,
            &self.base,
            self.identity.module_id,
            Box::new(move || {
                let Some(daemon) = updated.upgrade() else {
                    return;
                };
                if let (Some(agent), Some(update)) = (daemon.agent.get(), daemon.update.get()) {
                    agent.emit_global("update_changed", update.status());
                }
                daemon.pusher.lifecycle_changed();
            }),
        ));
        let mut idle = IdlePeriod::default();
        let mut last_lifecycle: Option<LifecycleSnapshot> = None;
        let mut ready = false;
        let mut maintenance_due = None;
        loop {
            if self.recycle.due() {
                Recycle::bound_shutdown();
                let host = self.slot().host.take();
                if let Some(host) = host {
                    host.shutdown();
                }
                return Err(ToolError::new(
                    ErrorCode::IoError,
                    "execution cleanup is unverified; the supervisor restarts the daemon",
                ));
            }
            let expiry = self.refresh_file_expiry(&agent);
            self.maintain_host();
            self.connect_frontend();
            let alarm_available = self.slot().host.as_ref().is_some_and(MagiskHost::wake_alarm_ready);
            let alarm_processed =
                self.alarm.take_processed() || (!alarm_available && self.alarm.acknowledge_unhandled());
            let (revision, lifecycle, grace) = self.lifecycle_activity();
            if let Some(update) = self.update.get() {
                let others_idle =
                    lifecycle.reasons.iter().all(|reason| matches!(*reason, "update" | "frontend_request"));
                update.apply_if_due(others_idle, self.pusher.frontend_visible());
            }
            wake_lock.set(!lifecycle.reasons.is_empty());
            // Suppress frequent frontend_request <-> standby poll transitions from flooding
            // daemon-stderr.log while keeping all meaningful lifecycle state/reason changes.
            let logged = {
                let reasons: Vec<&'static str> =
                    lifecycle.reasons.iter().copied().filter(|&reason| reason != "frontend_request").collect();
                let state =
                    if reasons.is_empty() && lifecycle.state == "working" { "standby" } else { lifecycle.state };
                LifecycleSnapshot { state, reasons, app_visible: lifecycle.app_visible }
            };
            if last_lifecycle.as_ref() != Some(&logged) {
                eprintln!("{}", logged.format_line(&Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)));
                last_lifecycle = Some(logged);
            }
            let now = boottime()?;
            if let Some(frontend) = idle.observe(now, revision, grace) {
                if let Some(next_due) = self.try_idle_exit(frontend, &mut app_wake)? {
                    return Ok(next_due);
                }
                idle.restart(now, frontend);
            }
            let idle_remaining = idle.remaining(now, grace);
            let next_maintenance_due = crate::maintenance_due_ms(expiry, alarm_available);
            if next_maintenance_due != maintenance_due {
                if let Some(due) = next_maintenance_due {
                    write_startup_line(&format!("{DAEMON_MAINTENANCE_DUE_PREFIX}{due}"))?;
                } else {
                    write_startup_line(DAEMON_MAINTENANCE_DUE_PREFIX)?;
                }
                maintenance_due = next_maintenance_due;
            }
            if !ready || alarm_processed {
                write_startup_line(DAEMON_READY_LINE)?;
                ready = true;
            }
            let timeout = self
                .next_host_deadline()
                .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                .into_iter()
                .chain(self.next_frontend_wait())
                .chain(expiry.map(|deadline| deadline.duration_since(SystemTime::now()).unwrap_or_default()))
                .chain(idle_remaining)
                .min();
            self.recycle.wait(timeout);
        }
    }

    fn lifecycle_activity(&self) -> (Option<u64>, LifecycleSnapshot, Duration) {
        let frontend = self.pusher.activity_snapshot();
        let mut reasons = Vec::new();
        if frontend.requests != 0 {
            reasons.push("frontend_request");
        }
        if frontend.reverse_requests != 0 {
            reasons.push("reverse_request");
        }
        if let Some(agent) = self.agent.get() {
            agent.activity_reasons(&mut reasons);
        }
        if self.update.get().is_some_and(|update| update.busy()) {
            reasons.push("update");
        }
        let (revision, snapshot) = resolve_lifecycle_activity(
            frontend.visible,
            frontend.revision,
            reasons,
            self.slot().host.as_ref().map(MagiskHost::activity),
        );
        let grace = if frontend.app_used { APP_IDLE_PERIOD } else { BACKGROUND_IDLE_PERIOD };
        (revision, snapshot, grace)
    }

    fn refresh_file_expiry(&self, agent: &Agent) -> Option<SystemTime> {
        let now = SystemTime::now();
        let next_screenshot = (|| -> Result<Option<SystemTime>, ToolError> {
            let next = agent.next_screenshot_expiry()?;
            if next.is_some_and(|due| due <= now) {
                agent.expire_screenshots()?;
                Ok(agent.next_screenshot_expiry()?.map(|due| if due <= now { now + FILE_EXPIRY_RETRY } else { due }))
            } else {
                Ok(next)
            }
        })();
        let next_screenshot = match next_screenshot {
            Ok(due) => due,
            Err(error) => {
                eprintln!("harnessgeekd: cannot expire screenshots: {error}");
                Some(now + FILE_EXPIRY_RETRY)
            }
        };
        next_screenshot.into_iter().chain(self.remove_expired_files()).min()
    }

    fn remove_expired_files(&self) -> Option<SystemTime> {
        let now = SystemTime::now();
        match tools::artifacts::expire_files(&self.base, now) {
            Ok(next) => next,
            Err(error) => {
                eprintln!("harnessgeekd: cannot expire output files and artifacts: {error}");
                Some(now + FILE_EXPIRY_RETRY)
            }
        }
    }

    fn bind_wake_socket(self: &Arc<Self>) -> Result<ActiveWakeSocket, ToolError> {
        let daemon = Arc::downgrade(self);
        let pusher = Arc::clone(&self.pusher);
        let alarm = Arc::clone(&self.alarm);
        ActiveWakeSocket::bind(&self.base, Arc::clone(&self.recycle), move |wake| match wake {
            DAEMON_APP_WAKE => {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.frontend_backoff.lock().unwrap_or_else(PoisonError::into_inner).reset();
                }
                pusher.app_woke();
            }
            DAEMON_ALARM_WAKE => alarm.wake(),
            _ => (),
        })
    }

    fn try_idle_exit(
        self: &Arc<Self>,
        frontend: u64,
        app_wake: &mut Option<ActiveWakeSocket>,
    ) -> Result<Option<IdleHandoff>, ToolError> {
        let mut slot = self.slot();
        let Some(host) = slot.host.as_ref() else {
            return Ok(None);
        };
        let mut reopened = false;
        let Some(watch_network) = host.close_if_idle(|| {
            if self.agent.get().is_some_and(|agent| agent.keeps_daemon_active()) {
                return false;
            }
            // A concurrent App wake either changes the frontend revision or reaches the
            // supervisor after this socket has closed and causes an immediate restart.
            let _ = app_wake.take();
            if self.pusher.begin_idle_shutdown(frontend) {
                return true;
            }
            match self.bind_wake_socket() {
                Ok(socket) => {
                    *app_wake = Some(socket);
                    reopened = true;
                    false
                }
                // Without a wake socket nothing could reach this daemon: exit idle instead of
                // failing, so the supervisor takes wakes again without crash backoff.
                Err(error) => {
                    eprintln!("harnessgeekd: cannot reopen the wake socket, exiting idle: {}", error.reason);
                    true
                }
            }
        }) else {
            drop(slot);
            if reopened {
                // The supervisor may have tried to forward a wake while the socket was closed.
                write_startup_line(DAEMON_READY_LINE)?;
                self.pusher.app_woke();
            }
            return Ok(None);
        };
        let host = slot.host.take().expect("idle host is present");
        drop(slot);
        let expiry = self.agent.get().and_then(|agent| match agent.next_screenshot_expiry() {
            Ok(due) => due,
            Err(error) => {
                eprintln!("harnessgeekd: cannot schedule screenshot expiry: {error}");
                None
            }
        });
        let expiry_ms = expiry
            .and_then(|due| crate::timestamp_ms(due, SCREENSHOT_WAKE_INTERVAL))
            .into_iter()
            .chain(self.remove_expired_files().and_then(|due| crate::timestamp_ms(due, SCREENSHOT_WAKE_INTERVAL)))
            .min();
        let next_due = host.next_due().into_iter().chain(expiry_ms).min();
        host.shutdown();
        Ok(Some(IdleHandoff { next_due, watch_network }))
    }

    /// Activates the host when its retry is due and observes an active host's facts.
    fn maintain_host(&self) {
        let mut slot = self.slot();
        let now = Instant::now();
        if slot.host.is_none() {
            if now >= slot.retry_at {
                self.activate(&mut slot);
            }
            return;
        }
        if slot.observation_retry_at.is_some_and(|deadline| now < deadline) {
            return;
        }
        // Only the module's presence is rechecked: its version was checked at start, and a
        // module that cannot be read for a moment keeps the state it had.
        let observation = match observe_module(&self.module_root, &self.identity) {
            Ok(observation) => observation,
            Err(error) => {
                slot.observation_retry_at = Some(now + MODULE_OBSERVATION_RETRY);
                eprintln!("harnessgeekd: module observation failed: {:?} {}", error.code, error.reason);
                return;
            }
        };
        slot.observation_retry_at = None;
        let module_ready = observation.presence(&self.identity).is_ok();
        slot.observation = Some(observation);
        if let Some(host) = slot.host.as_mut() {
            host.refresh_runtime_facts(module_ready);
        }
    }

    fn next_host_deadline(&self) -> Option<Instant> {
        let slot = self.slot();
        match &slot.host {
            Some(host) => slot.observation_retry_at.or_else(|| host.next_fact_retry()),
            None => Some(slot.retry_at),
        }
    }

    fn activate(&self, slot: &mut HostSlot) {
        let activated = (|| {
            let observation = observe_module(&self.module_root, &self.identity)?;
            slot.observation = Some(observation.clone());
            observation.readiness(&self.identity, VERSION_CODE)?;
            MagiskHost::activate(
                &self.module_root,
                &self.base,
                self.sdk_int,
                crate::host::magisk::HostServices {
                    recycle: Arc::clone(&self.recycle),
                    alarm: Arc::clone(&self.alarm),
                    agent: self.agent.get().map(Arc::downgrade).unwrap_or_default(),
                    capture_hide: self.overlay.get().map(|overlay| {
                        let overlay = Arc::clone(overlay);
                        Arc::new(move |hidden| overlay.set_capture_hidden(hidden)) as crate::tools::CaptureHide
                    }),
                },
            )
        })();
        match activated {
            Ok(host) => {
                slot.host = Some(host);
                slot.failure = None;
                slot.failures = 0;
                slot.observation_retry_at = None;
            }
            Err(error) => {
                eprintln!("harnessgeekd: Runtime activation failed: {:?} {}", error.code, error.reason);
                let delay = ACTIVATION_DELAYS_SECONDS[slot.failures.min(ACTIVATION_DELAYS_SECONDS.len() - 1)];
                slot.failures += 1;
                slot.retry_at = Instant::now() + Duration::from_secs(delay);
                slot.failure = Some(error);
            }
        }
    }

    /// Connects a frontend that is listening, unless one is already served.
    fn connect_frontend(self: &Arc<Self>) {
        if self.frontend_connected.load(Ordering::Acquire) {
            return;
        }
        {
            let backoff = self.frontend_backoff.lock().unwrap_or_else(PoisonError::into_inner);
            if backoff.retry_at.is_some_and(|at| Instant::now() < at) {
                return;
            }
        }
        let Ok(stream) = connect_abstract(self.identity.socket_name) else {
            return;
        };
        self.frontend_connected.store(true, Ordering::Release);
        let daemon = Arc::clone(self);
        thread::spawn(move || {
            let handler: Handler = {
                let daemon = Arc::clone(&daemon);
                Arc::new(move |operation, payload| daemon.handle(operation, payload))
            };
            let outcome = frontend::serve(stream, &daemon.identity, handler, &daemon.pusher);
            {
                let mut backoff = daemon.frontend_backoff.lock().unwrap_or_else(PoisonError::into_inner);
                match &outcome {
                    Ok(()) => backoff.reset(),
                    Err(error)
                        if matches!(error.code, ErrorCode::PermissionDenied | ErrorCode::ProtocolIncompatible) =>
                    {
                        backoff.record_failure();
                    }
                    Err(_) => backoff.reset(),
                }
            }
            if let Err(error) = outcome {
                // The only record of a frontend connection that ended or was refused.
                eprintln!("harnessgeekd: frontend connection ended: {:?} {}", error.code, error.reason);
            }
            daemon.frontend_connected.store(false, Ordering::Release);
            daemon.recycle.changed();
        });
    }

    fn next_frontend_wait(&self) -> Option<Duration> {
        if self.frontend_connected.load(Ordering::Acquire) {
            return None;
        }
        let backoff_wait = self
            .frontend_backoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retry_at
            .map(|at| at.saturating_duration_since(Instant::now()));
        let reverse_wait = (self.pusher.activity_snapshot().reverse_requests != 0 && !self.pusher.connected())
            .then_some(REVERSE_CONNECT_RETRY);
        match (backoff_wait, reverse_wait) {
            (Some(backoff), Some(reverse)) => Some(backoff.max(reverse)),
            (Some(backoff), None) => Some(backoff),
            (None, Some(reverse)) => Some(reverse),
            (None, None) => None,
        }
    }

    fn handle(&self, operation: &str, payload: &Value) -> Value {
        if let Some(answered) = self.agent.get().and_then(|agent| agent.handle(operation, payload)) {
            return answered.unwrap_or_else(|error| error_payload(&error));
        }
        let answered = match operation {
            "status" => {
                if let Some(overlay) = self.overlay.get() {
                    overlay.sync_current();
                }
                Ok(self.status())
            }
            "submit" => self.submit(payload),
            "diagnostics_snapshot" => Ok(self.diagnostics_snapshot()),
            "maintenance_state" => Ok(self.maintenance_state()),
            "reset_runtime_data" => self.reset_runtime_data(),
            "update.status" | "update.check" | "update.install" => self.update.get().map_or_else(
                || Err(ToolError::new(ErrorCode::CapabilityUnavailable, "the updater is not ready")),
                |update| {
                    match operation {
                        "update.check" => update.check(payload["force"] == true),
                        "update.install" => update.install(payload["now"] == true)?,
                        _ => {}
                    }
                    Ok(update.status())
                },
            ),
            _ => Err(ToolError::new(ErrorCode::ProtocolIncompatible, "unknown frontend operation")),
        };
        answered.unwrap_or_else(|error| error_payload(&error))
    }

    fn status(&self) -> Value {
        let slot = self.slot();
        let mut status = json!({
            "schema_version": 1,
            "module_id": self.identity.module_id,
            "version_name": env!("CARGO_PKG_VERSION"),
            "version_code": VERSION_CODE,
            "started": slot.host.is_some(),
        });
        if let Some(host) = &slot.host {
            status["runtime_instance_id"] = Value::from(host.instance_id().as_str());
            status["helper_ready"] = Value::from(host.helper_ready());
            status["module_ready"] = Value::from(host.module_ready());
        }
        if let Some(observation) = &slot.observation {
            status["module_version_code"] = Value::from(observation.module_version_code);
        }
        if let Some(error) = &slot.failure {
            status["start_failure"] = error_payload(error)["error"].clone();
        }
        status
    }

    fn submit(&self, payload: &Value) -> Result<Value, ToolError> {
        let envelope = payload.get("envelope").filter(|value| value.is_object()).ok_or_else(invalid_payload)?;
        let encoded = serde_json::to_vec(envelope).map_err(|_| invalid_payload())?;
        let tools = self.tools()?;
        let response = match decode_envelope(envelope, &encoded) {
            Ok(request) => {
                let ToolInput { tool, action, input } = request.payload;
                match tools.call(&tool, &action, input) {
                    Ok(result) => PublicResponse::success(request.request_id, result),
                    Err(error) => PublicResponse::error(Some(request.request_id), error),
                }
            }
            Err(error) => *error,
        };
        serde_json::to_value(response)
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "tool response encoding failed"))
    }

    /// The Runtime session, the current host status or why it did not start, and the daemon's
    /// recent stderr (the supervisor's log files, oldest first), for the App's diagnostics export.
    fn diagnostics_snapshot(&self) -> Value {
        let slot = self.slot();
        let mut snapshot = json!({
            "schema_version": 1,
            "session": {"started": slot.host.is_some(), "host": "magisk_backend"},
            "log": daemon_log(&self.base.join("logs")),
        });
        if let Some(host) = &slot.host {
            snapshot["status"] = json!(host.status());
        }
        if let Some(error) = &slot.failure {
            snapshot["start_failure"] = error_payload(error)["error"].clone();
        }
        snapshot
    }

    fn maintenance_state(&self) -> Value {
        let slot = self.slot();
        let corrupt = slot.failure.as_ref().is_some_and(|error| error.reason == tools::STATE_CORRUPT);
        json!({
            "schema_version": 1,
            "blocker": if corrupt { "store_corrupt" } else { "none" },
            "cleanup": "verified",
        })
    }

    fn reset_runtime_data(&self) -> Result<Value, ToolError> {
        let tools_to_stop = {
            let mut slot = self.slot();
            if slot.resetting {
                return Err(ToolError::new(ErrorCode::HostTransitionPending, "a backend reset is already running"));
            }
            let tools = if let Some(host) = slot.host.as_ref() {
                Some(Arc::clone(host.tools()))
            } else if slot.failure.as_ref().is_some_and(|error| error.reason == tools::STATE_CORRUPT) {
                None
            } else {
                return Err(ToolError::new(ErrorCode::HostTransitionPending, "the backend is not ready to reset"));
            };
            slot.resetting = true;
            tools
        };
        struct ResetGuard<'a>(&'a Daemon);
        impl Drop for ResetGuard<'_> {
            fn drop(&mut self) {
                self.0.slot().resetting = false;
            }
        }
        let _guard = ResetGuard(self);
        if let Some(tools) = tools_to_stop {
            tools.stop_for_reset()?;
            let host = self.slot().host.take();
            if let Some(host) = host {
                host.shutdown();
            }
        }
        let cleared = tools::clear_state(&self.base);
        let mut slot = self.slot();
        slot.failures = 0;
        self.activate(&mut slot);
        let activation_failure = slot.failure.clone();
        drop(slot);
        cleared?;
        if let Some(error) = activation_failure {
            return Err(error);
        }
        Ok(json!({"schema_version": 1, "reset": true}))
    }

    fn tools(&self) -> Result<Arc<Tools>, ToolError> {
        self.slot()
            .host
            .as_ref()
            .map(|host| Arc::clone(host.tools()))
            .ok_or_else(|| ToolError::new(ErrorCode::CapabilityUnavailable, "Magisk Runtime is not started"))
    }

    fn slot(&self) -> MutexGuard<'_, HostSlot> {
        self.host.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LifecycleSnapshot {
    state: &'static str,
    reasons: Vec<&'static str>,
    app_visible: bool,
}

impl LifecycleSnapshot {
    fn format_line(&self, utc_timestamp: &str) -> String {
        format!(
            "{utc_timestamp} harnessgeekd: lifecycle state={} reasons=[{}] app_visible={}",
            self.state,
            self.reasons.join(","),
            self.app_visible
        )
    }
}

struct ActiveWakeSocket {
    path: PathBuf,
    stopped: Arc<AtomicBool>,
    socket: UnixDatagram,
}

impl ActiveWakeSocket {
    fn bind(base: &Path, recycle: Arc<Recycle>, on_wake: impl Fn(u8) + Send + 'static) -> Result<Self, ToolError> {
        let path = base.join(ACTIVE_DAEMON_WAKE_SOCKET);
        let mut result = UnixDatagram::bind(&path);
        if result.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::AddrInUse) {
            let stale = fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_socket())
                && UnixDatagram::unbound()
                    .and_then(|probe| probe.connect(&path))
                    .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused);
            if stale {
                fs::remove_file(&path)
                    .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot remove stale wake socket", &error))?;
                result = UnixDatagram::bind(&path);
            }
        }
        let socket = result
            .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot listen for forwarded App wakes", &error))?;
        let stopper = socket
            .try_clone()
            .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot share App wake socket", &error))?;
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = Arc::clone(&stopped);
        let guard = Self { path, stopped, socket: stopper };
        thread::Builder::new()
            .name("daemon-app-wake".to_owned())
            .spawn(move || {
                let mut byte = [0];
                loop {
                    match socket.recv(&mut byte) {
                        Ok(_) if worker_stopped.load(Ordering::Acquire) => break,
                        Ok(1) => on_wake(byte[0]),
                        Ok(_) => {}
                        Err(_) if worker_stopped.load(Ordering::Acquire) => break,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            eprintln!("harnessgeekd: App wake receiver failed: {error}");
                            recycle.request();
                            break;
                        }
                    }
                }
            })
            .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot start App wake receiver", &error))?;
        Ok(guard)
    }
}

impl Drop for ActiveWakeSocket {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        if let Ok(poke) = UnixDatagram::unbound() {
            let _ = poke.send_to(&[0], &self.path);
        }
        if let Err(error) = fs::remove_file(&self.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("harnessgeekd: cannot remove App wake socket: {error}");
        }
    }
}

fn watch_modules(module: &Path, recycle: Arc<Recycle>) -> Result<(), ToolError> {
    fn name(path: &Path) -> Result<CString, ToolError> {
        CString::new(path.as_os_str().as_bytes()).map_err(|_| ToolError::invalid("module watch path contains NUL"))
    }

    const MASK: u32 = libc::IN_ATTRIB
        | libc::IN_CREATE
        | libc::IN_CLOSE_WRITE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    let directory = module.parent().ok_or_else(|| ToolError::invalid("module has no parent"))?;
    let modules = [
        name(&directory.join(ModuleIdentity::stable().module_id))?,
        name(&directory.join(ModuleIdentity::debug().module_id))?,
    ];
    let directory = name(directory)?;
    let descriptor = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if descriptor < 0 {
        return Err(ToolError::os(ErrorCode::IoError, "cannot initialize module watcher", &io::Error::last_os_error()));
    }
    let mut events = unsafe { fs::File::from_raw_fd(descriptor) };
    if unsafe { libc::inotify_add_watch(descriptor, directory.as_ptr(), MASK) } < 0 {
        return Err(ToolError::os(
            ErrorCode::IoError,
            "cannot watch the modules directory",
            &io::Error::last_os_error(),
        ));
    }

    let update_watches = move |descriptor| -> io::Result<()> {
        for module in &modules {
            if unsafe { libc::inotify_add_watch(descriptor, module.as_ptr(), MASK) } < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::NotFound {
                    return Err(error);
                }
            }
        }
        Ok(())
    };
    update_watches(descriptor)
        .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot watch module files", &error))?;
    thread::Builder::new()
        .name("daemon-module-watch".to_owned())
        .spawn(move || {
            let mut buffer = [0; 4096];
            let watch = (|| -> io::Result<()> {
                loop {
                    match events.read(&mut buffer) {
                        Ok(0) => return Err(io::Error::other("module watch closed")),
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error),
                    }
                    update_watches(events.as_raw_fd())?;
                    recycle.changed();
                }
            })();
            if let Err(error) = watch {
                eprintln!("harnessgeekd: module watcher failed: {error}");
                recycle.request();
            }
        })
        .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot start module watcher", &error))?;
    Ok(())
}

#[derive(Default)]
struct IdlePeriod(Option<(u64, Duration)>);

impl IdlePeriod {
    fn observe(&mut self, now: Duration, revision: Option<u64>, grace: Duration) -> Option<u64> {
        let Some(revision) = revision else {
            self.0 = None;
            return None;
        };
        let (observed, since) = self.0.get_or_insert((revision, now));
        if *observed != revision {
            (*observed, *since) = (revision, now);
        }
        (now.saturating_sub(*since) >= grace).then_some(revision)
    }

    fn restart(&mut self, now: Duration, revision: u64) {
        self.0 = Some((revision, now));
    }

    fn remaining(&self, now: Duration, grace: Duration) -> Option<Duration> {
        self.0.map(|(_, since)| grace.saturating_sub(now.saturating_sub(since)))
    }
}

fn browser_search(frontend: &ReverseFrontend, input: WebSearchInput) -> Result<Vec<WebSearchResult>, ToolError> {
    let _activity = frontend
        .reserve_activity()
        .ok_or_else(|| ToolError::new(ErrorCode::CapabilityUnavailable, "daemon is ending its idle instance"))?;
    frontend
        .request(WEB_SEARCH_OPERATION, input, FRONTEND_SEARCH_TIMEOUT, || Ok(true))?
        .ok_or_else(|| ToolError::new(ErrorCode::InternalError, "browser search did not start"))
}

fn initialize_store(base: &Path) -> Result<(), ToolError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)
        .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot create the state directory", &error))?;
    fs::set_permissions(base, fs::Permissions::from_mode(0o700))
        .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot protect the state directory", &error))
}

fn decode_envelope(value: &Value, encoded: &[u8]) -> Result<PublicRequest<ToolInput>, Box<PublicResponse<Value>>> {
    let rejected = |id, error| Box::new(PublicResponse::error(id, error));
    if encoded.len() > tools::FRAME_LIMIT {
        return Err(rejected(None, PublicError::new(ErrorCode::ResourceLimit, "contract.request")));
    }
    let request_id = value["request_id"].as_str().and_then(|id| RequestId::parse(id.to_owned()).ok());
    if value["protocol_version"]
        .as_u64()
        .is_some_and(|version| version != u64::from(crate::host::envelope::PUBLIC_PROTOCOL_VERSION))
    {
        return Err(rejected(request_id, PublicError::new(ErrorCode::ProtocolIncompatible, "contract.request")));
    }
    serde_json::from_slice(encoded).map_err(|error| {
        let operation = tool_schema::tool_operation(
            value["payload"]["tool"].as_str().unwrap_or_default(),
            value["payload"]["action"].as_str().unwrap_or_default(),
        );
        let (field, reason) = tool_schema::diagnose_public_request_error(value, &error.to_string());
        rejected(request_id, PublicError::invalid_argument(operation, field, reason))
    })
}

fn boottime() -> Result<Duration, ToolError> {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the output is a live writable timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
        return Err(ToolError::os(ErrorCode::IoError, "cannot read the boot clock", &io::Error::last_os_error()));
    }
    let seconds = u64::try_from(now.tv_sec).map_err(|_| io_error("boot clock is invalid"))?;
    Ok(Duration::new(seconds, now.tv_nsec as u32))
}

fn invalid_payload() -> ToolError {
    ToolError::invalid("invalid frontend request payload")
}

const fn io_error(reason: &'static str) -> ToolError {
    ToolError::new(ErrorCode::IoError, reason)
}

fn resolve_lifecycle_activity(
    app_visible: bool,
    frontend_revision: u64,
    mut reasons: Vec<&'static str>,
    tools: Option<Vec<&'static str>>,
) -> (Option<u64>, LifecycleSnapshot) {
    let started = tools.is_some();
    reasons.extend(tools.into_iter().flatten());
    let working = !reasons.is_empty();
    let revision = (started && !working && !app_visible).then_some(frontend_revision);
    let snapshot = LifecycleSnapshot { state: if working { "working" } else { "standby" }, reasons, app_visible };
    (revision, snapshot)
}

/// The supervisor's daemon log, its rotated files first; each file is at most 64 KiB.
fn daemon_log(directory: &std::path::Path) -> String {
    let current = directory.join(common::LOG_FILE_NAME);
    (1..=common::LOG_BACKUP_FILES)
        .rev()
        .map(|index| common::log_backup_path(&current, index))
        .chain([current.clone()])
        .filter_map(|path| std::fs::read(path).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect()
}

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn forwarded_app_wake_reaches_the_daemon_waiter() {
        let directory = std::env::temp_dir().join(format!("hg-app-wake-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let recycle = Arc::new(Recycle::default());
        let on_app = Arc::clone(&recycle);
        let wake = ActiveWakeSocket::bind(&directory, Arc::clone(&recycle), move |_| on_app.changed()).unwrap();
        assert!(ActiveWakeSocket::bind(&directory, Arc::clone(&recycle), |_| {}).is_err());
        UnixDatagram::unbound()
            .unwrap()
            .send_to(&[DAEMON_APP_WAKE], directory.join(ACTIVE_DAEMON_WAKE_SOCKET))
            .unwrap();
        let (finished, done) = std::sync::mpsc::sync_channel(1);
        let waiter = Arc::clone(&recycle);
        let thread = thread::spawn(move || {
            waiter.wait(None);
            finished.send(()).unwrap();
        });
        let received = done.recv_timeout(Duration::from_secs(1));
        if received.is_err() {
            recycle.changed();
        }
        thread.join().unwrap();
        drop(wake);
        assert!(!directory.join(ACTIVE_DAEMON_WAKE_SOCKET).exists());
        fs::remove_dir(directory).unwrap();
        received.unwrap();
    }

    #[test]
    fn idle_requires_sixty_seconds_without_new_frontend_or_runtime_activity() {
        let mut idle = IdlePeriod::default();
        let mut observe = |seconds, revision| idle.observe(Duration::from_secs(seconds), revision, APP_IDLE_PERIOD);
        assert_eq!(observe(10, Some(0)), None);
        assert_eq!(observe(69, Some(0)), None);
        assert_eq!(observe(70, Some(1)), None);
        assert_eq!(observe(130, None), None);
        assert_eq!(observe(131, Some(1)), None);
        assert_eq!(observe(190, Some(1)), None);
        assert_eq!(observe(191, Some(1)), Some(1));
    }

    #[test]
    fn b4_lifecycle_snapshot_formats_utc_state_reasons_and_visibility() {
        let snapshot = LifecycleSnapshot {
            state: "working",
            reasons: vec!["frontend_request", "runtime_tasks"],
            app_visible: true,
        };
        assert_eq!(
            snapshot.format_line("2026-12-04T06:00:00.123Z"),
            "2026-12-04T06:00:00.123Z harnessgeekd: lifecycle state=working reasons=[frontend_request,runtime_tasks] app_visible=true"
        );
    }

    #[test]
    fn visibility_prevents_exit_without_requiring_a_wake_lock() {
        let (revision, snapshot) = resolve_lifecycle_activity(true, 7, Vec::new(), Some(Vec::new()));
        assert_eq!(revision, None);
        assert_eq!(snapshot.state, "standby");
        assert!(snapshot.reasons.is_empty());

        let (revision, snapshot) =
            resolve_lifecycle_activity(true, 7, vec!["frontend_request"], Some(vec!["runtime_tasks"]));
        assert_eq!(revision, None);
        assert_eq!(snapshot.state, "working");
        assert_eq!(snapshot.reasons, vec!["frontend_request", "runtime_tasks"]);

        let (revision, snapshot) = resolve_lifecycle_activity(false, 7, Vec::new(), Some(Vec::new()));
        assert_eq!(revision, Some(7));
        assert_eq!(snapshot.state, "standby");
    }

    #[test]
    fn background_grace_and_screenshot_wake_rounding() {
        let mut idle = IdlePeriod::default();
        let revision = Some(1);
        assert_eq!(idle.observe(Duration::from_secs(100), revision, BACKGROUND_IDLE_PERIOD), None);
        assert_eq!(idle.observe(Duration::from_secs(104), revision, BACKGROUND_IDLE_PERIOD), None);
        assert_eq!(idle.observe(Duration::from_secs(105), revision, BACKGROUND_IDLE_PERIOD), revision);
        let exact_hour = SystemTime::UNIX_EPOCH + SCREENSHOT_WAKE_INTERVAL;
        assert_eq!(crate::timestamp_ms(exact_hour, SCREENSHOT_WAKE_INTERVAL), Some(3_600_000));
        assert_eq!(
            crate::timestamp_ms(exact_hour + Duration::from_nanos(1), SCREENSHOT_WAKE_INTERVAL),
            Some(7_200_000)
        );
    }
}
