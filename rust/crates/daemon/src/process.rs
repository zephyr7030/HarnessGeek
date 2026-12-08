//! The root edition's daemon. It owns its canonical store under `/data/adb/harnessgeek`, is the
//! only Runtime host that store ever has and answers the frontend App, which only shows and
//! changes this daemon's state.

use crate::{
    ModuleIdentity, ModuleObservation,
    device_facts::AndroidDevice,
    frontend::{self, Handler, Pusher, error_payload},
    magisk_guard_recovery::{ProcFacts, read_boot_id},
    magisk_host::{MagiskHost, VERSION_CODE, fixed_property, observe_module},
    recycle::Recycle,
    reverse_frontend::ReverseFrontend,
    session_notifications::{NoticeQueue, grant_frontend_permission},
    unix_transport::connect_abstract,
    update::Updater,
    wake_lock::WakeLock,
};
use agent::{
    host::{AgentHost, EventPort},
    tools::RuntimePort,
};
use chrono::{SecondsFormat, Utc};
use common::{
    ACTIVE_DAEMON_WAKE_SOCKET, DAEMON_ALARM_WAKE, DAEMON_APP_WAKE, DAEMON_IDLE_EXIT,
    DAEMON_MAINTENANCE_DUE_PREFIX, DAEMON_NEXT_DUE_PREFIX, DAEMON_READY_LINE,
    DAEMON_WATCH_NETWORK_LINE, DaemonStart,
};
use contract::{
    ErrorCode, RuntimeHost, SessionNotification, UuidV4, WEB_SEARCH_OPERATION, WebSearchInput,
    WebSearchResult,
};
use domain::DomainError;
use persistence::{
    CanonicalState, FaultFileStore, MaintenanceBlocker, RuntimeOwner, RuntimeResetIntent,
    StateStore,
};
use runtime::{AutomationClock, BoottimeClock, OUTPUT_FILE_LIFETIME, OutputFiles};
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs,
    io::{self, Read, Write},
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
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const APP_IDLE_PERIOD: Duration = Duration::from_secs(60);
const BACKGROUND_IDLE_PERIOD: Duration = Duration::from_secs(5);
const SCREENSHOT_WAKE_INTERVAL: Duration = Duration::from_secs(60 * 60);
const FRONTEND_SEARCH_TIMEOUT: Duration = Duration::from_secs(20);
const MODULE_OBSERVATION_RETRY: Duration = Duration::from_secs(5);
const FILE_EXPIRY_RETRY: Duration = Duration::from_secs(5 * 60);
/// The waits before another activation attempt after a failed one.
const ACTIVATION_DELAYS_SECONDS: [u64; 6] = [1, 2, 4, 8, 16, 30];
/// How long a cleared stranded execution waits for an instance that still holds the live lock.
const STRANDED_CLEAR_WAIT: Duration = Duration::from_secs(20);
const LIVE_LOCK_RELEASE_WAIT: Duration = Duration::from_secs(5);
/// The S-SEC-005 bound on one fault file.
const FAULT_FILE_LIMIT_BYTES: u64 = 65_536;

pub fn main() -> ExitCode {
    // Magisk starts services with umask 0; everything this daemon creates is its own alone.
    unsafe { libc::umask(0o077) };
    let arguments = std::env::args().collect::<Vec<_>>();
    if arguments.get(1).map(String::as_str) == Some("guard") {
        return crate::guard::main(&arguments[2..]);
    }
    if std::env::args().nth(1).as_deref() == Some("--grant-frontend-notifications") {
        return match grant_frontend_permission(build_identity()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!(
                    "harnessgeekd: cannot grant frontend notification permission: {}",
                    error.reason
                );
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

fn run() -> Result<(), DomainError> {
    let reason = std::env::args()
        .nth(1)
        .map_or(Ok(DaemonStart::Boot), |argument| {
            DaemonStart::from_argument(&argument)
                .ok_or_else(|| DomainError::invalid("invalid daemon startup reason"))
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

pub(crate) fn write_startup_line(line: &str) -> Result<(), DomainError> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .map_err(|error| {
            DomainError::os(
                ErrorCode::IoError,
                "cannot report daemon lifecycle to supervisor",
                &error,
            )
        })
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
    store: Arc<StateStore>,
    recycle: Arc<Recycle>,
    alarm: Arc<crate::automation_wake::AlarmDelivery>,
    host: Mutex<HostSlot>,
    frontend_connected: AtomicBool,
    pusher: Arc<Pusher>,
    agent: OnceLock<Arc<AgentHost>>,
    update: OnceLock<Arc<Updater>>,
}

struct HostSlot {
    host: Option<MagiskHost>,
    observation: Option<ModuleObservation>,
    failure: Option<DomainError>,
    failures: usize,
    retry_at: Instant,
    observation_retry_at: Option<Instant>,
}

impl Daemon {
    fn discover() -> Result<Self, DomainError> {
        let executable = fs::canonicalize(
            std::env::current_exe().map_err(|_| io_error("cannot resolve daemon executable"))?,
        )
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
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "daemon executable is outside its fixed module identity",
            ));
        }
        let sdk_int = fixed_property("ro.build.version.sdk")?
            .parse()
            .ok()
            .filter(|value| (33..=37).contains(value))
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::CapabilityUnavailable,
                    "device SDK has no fixed helper",
                )
            })?;
        let base = identity.state_base();
        let store = Arc::new(initialize_store(&base)?);
        let recycle = Arc::new(Recycle::default());
        let pusher = Arc::new(Pusher::with_lifecycle(Arc::clone(&recycle)));
        Ok(Self {
            identity,
            module_root,
            base,
            sdk_int,
            store,
            alarm: Arc::new(crate::automation_wake::AlarmDelivery::new(Arc::clone(
                &recycle,
            ))),
            recycle,
            host: Mutex::new(HostSlot {
                host: None,
                observation: None,
                failure: None,
                failures: 0,
                retry_at: Instant::now(),
                observation_retry_at: None,
            }),
            frontend_connected: AtomicBool::new(false),
            pusher,
            agent: OnceLock::new(),
            update: OnceLock::new(),
        })
    }

    fn run(self: Arc<Self>, reason: DaemonStart) -> Result<IdleHandoff, DomainError> {
        if reason == DaemonStart::Wake {
            self.pusher.app_woke();
        }
        let mut app_wake = Some(self.bind_wake_socket()?);
        watch_modules(&self.module_root, Arc::clone(&self.recycle))?;
        let mut wake_lock = WakeLock::new(self.identity);
        let daemon = Arc::downgrade(&self);
        let frontend = Arc::new(ReverseFrontend::new(
            self.identity,
            Arc::clone(&self.pusher),
        ));
        let notices = NoticeQueue::start(Arc::clone(&frontend), self.identity, move |notice| {
            let Some(daemon) = daemon.upgrade() else {
                return Ok(false);
            };
            match daemon.agent.get() {
                Some(agent) => agent.permits_notice(notice),
                None => Ok(false),
            }
        });
        let agent = AgentHost::new(
            &self.base,
            &self.module_root,
            env!("CARGO_PKG_VERSION"),
            Arc::new(DaemonRuntime {
                daemon: Arc::downgrade(&self),
                frontend,
            }),
            Arc::new(AndroidDevice),
            Arc::new(LinkEvents {
                pusher: Arc::clone(&self.pusher),
                notices,
            }),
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
                return Err(DomainError::new(
                    ErrorCode::IoError,
                    "execution cleanup is unverified; the supervisor restarts the daemon",
                ));
            }
            let expiry = self.refresh_file_expiry(&agent);
            self.maintain_host();
            self.connect_frontend();
            let alarm_available = self
                .slot()
                .host
                .as_ref()
                .is_some_and(MagiskHost::wake_alarm_ready);
            let alarm_processed = self.alarm.take_processed()
                || (!alarm_available && self.alarm.acknowledge_unhandled());
            let (revision, lifecycle, grace) = self.lifecycle_activity();
            if let Some(update) = self.update.get() {
                let others_idle = lifecycle
                    .reasons
                    .iter()
                    .all(|reason| matches!(*reason, "update" | "frontend_request"));
                update.apply_if_due(others_idle, self.pusher.frontend_visible());
            }
            wake_lock.set(!lifecycle.reasons.is_empty());
            if last_lifecycle.as_ref() != Some(&lifecycle) {
                eprintln!(
                    "{}",
                    lifecycle.format_line(&Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true))
                );
                last_lifecycle = Some(lifecycle);
            }
            let now = Duration::from_millis(BoottimeClock.boot_millis()?);
            if let Some((front, runtime)) = idle.observe(now, revision, grace) {
                if let Some(next_due) = self.try_idle_exit(front, runtime, &mut app_wake)? {
                    return Ok(next_due);
                }
                idle.restart(now, (front, runtime));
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
                .chain(expiry.map(|deadline| {
                    deadline
                        .duration_since(SystemTime::now())
                        .unwrap_or_default()
                }))
                .chain(idle_remaining)
                .min();
            self.recycle.wait(timeout);
        }
    }

    fn lifecycle_activity(&self) -> (Option<(u64, u64)>, LifecycleSnapshot, Duration) {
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
            self.slot().host.as_ref().map(MagiskHost::idle_activity),
        );
        let grace = if frontend.app_used {
            APP_IDLE_PERIOD
        } else {
            BACKGROUND_IDLE_PERIOD
        };
        (revision, snapshot, grace)
    }

    fn refresh_file_expiry(&self, agent: &AgentHost) -> Option<SystemTime> {
        let now = SystemTime::now();
        let next_screenshot = (|| -> Result<Option<SystemTime>, DomainError> {
            let next = agent.next_screenshot_expiry()?;
            if next.is_some_and(|due| due <= now) {
                agent.expire_screenshots()?;
                Ok(agent.next_screenshot_expiry()?.map(|due| {
                    if due <= now {
                        now + FILE_EXPIRY_RETRY
                    } else {
                        due
                    }
                }))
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
        next_screenshot
            .into_iter()
            .chain(self.remove_expired_outputs())
            .min()
    }

    fn remove_expired_outputs(&self) -> Option<SystemTime> {
        let now = SystemTime::now();
        match OutputFiles::new(&self.base).remove_expired(now, OUTPUT_FILE_LIFETIME) {
            Ok(next) => next,
            Err(error) => {
                eprintln!("harnessgeekd: cannot expire output files: {error}");
                Some(now + FILE_EXPIRY_RETRY)
            }
        }
    }

    fn bind_wake_socket(&self) -> Result<ActiveWakeSocket, DomainError> {
        let pusher = Arc::clone(&self.pusher);
        let alarm = Arc::clone(&self.alarm);
        ActiveWakeSocket::bind(
            &self.base,
            Arc::clone(&self.recycle),
            move |wake| match wake {
                DAEMON_APP_WAKE => pusher.app_woke(),
                DAEMON_ALARM_WAKE => alarm.wake(),
                _ => (),
            },
        )
    }

    fn try_idle_exit(
        &self,
        frontend: u64,
        runtime: u64,
        app_wake: &mut Option<ActiveWakeSocket>,
    ) -> Result<Option<IdleHandoff>, DomainError> {
        let mut slot = self.slot();
        let Some(host) = slot.host.as_ref() else {
            return Ok(None);
        };
        let (idle, watch_network) = match host.lock_idle(runtime) {
            Ok(Some(idle)) => idle,
            Ok(None) => return Ok(None),
            Err(error) => {
                eprintln!("harnessgeekd: cannot confirm idle exit: {}", error.reason);
                return Ok(None);
            }
        };
        if self
            .agent
            .get()
            .is_some_and(|agent| agent.keeps_daemon_active())
        {
            return Ok(None);
        }
        // Close the wake socket before checking frontend revision so any concurrent App wake
        // either bumps revision here or gets NotFound in the supervisor and triggers immediate restart.
        let _ = app_wake.take();
        if !self.pusher.begin_idle_shutdown(frontend) {
            match self.bind_wake_socket() {
                Ok(socket) => {
                    drop(idle);
                    drop(slot);
                    *app_wake = Some(socket);
                    // The supervisor may have failed to forward an App wake while the socket
                    // was closed: say the socket is live again, and act on that wake here.
                    write_startup_line(DAEMON_READY_LINE)?;
                    self.pusher.app_woke();
                    return Ok(None);
                }
                // Without a wake socket nothing could reach this daemon: exit idle instead of
                // failing, so the supervisor takes wakes again without crash backoff.
                Err(error) => eprintln!(
                    "harnessgeekd: cannot reopen the wake socket, exiting idle: {}",
                    error.reason
                ),
            }
        }
        let host = slot.host.take().expect("idle host is present");
        drop(slot);
        let expiry = self
            .agent
            .get()
            .and_then(|agent| match agent.next_screenshot_expiry() {
                Ok(due) => due,
                Err(error) => {
                    eprintln!("harnessgeekd: cannot schedule screenshot expiry: {error}");
                    None
                }
            });
        let expiry_ms = expiry
            .and_then(|due| crate::timestamp_ms(due, SCREENSHOT_WAKE_INTERVAL))
            .into_iter()
            .chain(
                self.remove_expired_outputs()
                    .and_then(|due| crate::timestamp_ms(due, Duration::from_millis(1))),
            )
            .min();
        let next_due = host.next_due().into_iter().chain(expiry_ms).min();
        host.shutdown();
        drop(idle);
        Ok(Some(IdleHandoff {
            next_due,
            watch_network,
        }))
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
        if slot
            .observation_retry_at
            .is_some_and(|deadline| now < deadline)
        {
            return;
        }
        // Only the module's presence is rechecked: its version was checked at start, and a
        // module that cannot be read for a moment keeps the state it had.
        let observation = match observe_module(&self.module_root, &self.identity) {
            Ok(observation) => observation,
            Err(error) => {
                slot.observation_retry_at = Some(now + MODULE_OBSERVATION_RETRY);
                eprintln!(
                    "harnessgeekd: module observation failed: {:?} {}",
                    error.code, error.reason
                );
                return;
            }
        };
        slot.observation_retry_at = None;
        let module_ready = observation.presence(&self.identity).is_ok();
        slot.observation = Some(observation);
        if let Some(host) = slot.host.as_mut()
            && let Err(error) = host.refresh_runtime_facts(module_ready)
        {
            slot.observation_retry_at = Some(now + MODULE_OBSERVATION_RETRY);
            eprintln!(
                "harnessgeekd: runtime fact refresh failed: {:?} {}",
                error.code, error.reason
            );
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
            let owner = self.store.read_owner()?;
            if owner.host != RuntimeHost::MagiskBackend {
                return Err(DomainError::new(
                    ErrorCode::StaleAuthority,
                    "the canonical store belongs to another host",
                ));
            }
            MagiskHost::activate(
                Arc::clone(&self.store),
                &self.identity,
                &self.module_root,
                &self.base,
                self.sdk_int,
                owner,
                crate::magisk_host::HostServices {
                    recycle: Arc::clone(&self.recycle),
                    alarm: Arc::clone(&self.alarm),
                    agent: self.agent.get().map(Arc::downgrade).unwrap_or_default(),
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
                eprintln!(
                    "harnessgeekd: Runtime activation failed: {:?} {}",
                    error.code, error.reason
                );
                let delay = ACTIVATION_DELAYS_SECONDS
                    [slot.failures.min(ACTIVATION_DELAYS_SECONDS.len() - 1)];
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
            if let Err(error) = frontend::serve(stream, &daemon.identity, handler, &daemon.pusher) {
                // The only record of a frontend connection that ended or was refused.
                eprintln!(
                    "harnessgeekd: frontend connection ended: {:?} {}",
                    error.code, error.reason
                );
            }
            daemon.frontend_connected.store(false, Ordering::Release);
            daemon.recycle.changed();
        });
    }

    fn handle(&self, operation: &str, payload: &Value) -> Value {
        if let Some(answered) = self
            .agent
            .get()
            .and_then(|agent| agent.handle(operation, payload))
        {
            return answered.unwrap_or_else(|error| error_payload(&error));
        }
        let answered = match operation {
            "status" => Ok(self.status()),
            "submit" => self.submit(payload),
            "diagnostics_snapshot" => Ok(self.diagnostics_snapshot()),
            "maintenance_state" => self.maintenance_state(),
            "fault_files" => Ok(self.fault_files()),
            "reset_runtime_data" => Ok(self.reset_runtime_data()),
            "stranded_executions" => persistence::stranded_execution_count(&self.base)
                .map(|count| json!({"count": count})),
            "clear_stranded_executions" => Ok(self.clear_stranded_executions()),
            "update.status" | "update.check" | "update.install" => self.update.get().map_or_else(
                || {
                    Err(DomainError::new(
                        ErrorCode::CapabilityUnavailable,
                        "the updater is not ready",
                    ))
                },
                |update| {
                    match operation {
                        "update.check" => update.check(payload["force"] == true),
                        "update.install" => update.install(payload["now"] == true)?,
                        _ => {}
                    }
                    Ok(update.status())
                },
            ),
            _ => Err(DomainError::new(
                ErrorCode::ProtocolIncompatible,
                "unknown frontend operation",
            )),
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
            status["root_guard_ready"] = Value::from(host.guard_ready());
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

    fn submit(&self, payload: &Value) -> Result<Value, DomainError> {
        let envelope = payload
            .get("envelope")
            .filter(|value| value.is_object())
            .ok_or_else(invalid_payload)?;
        let encoded = serde_json::to_vec(envelope).map_err(|_| invalid_payload())?;
        let response = self.submitter()?.submit_blocking(encoded)?;
        serde_json::from_slice(&response)
            .map_err(|_| io_error("Magisk Runtime response is invalid"))
    }

    /// The Runtime session plus a full status read, as the frontend's diagnostics show them.
    fn diagnostics_snapshot(&self) -> Value {
        let status = self.submit(&json!({"envelope": {
            "protocol_version": 1,
            "request_id": uuid::Uuid::new_v4().hyphenated().to_string(),
            "payload": {"tool": "context", "action": "status", "input": {"detail": "full"}},
        }}));
        let started = self.slot().host.is_some();
        let mut snapshot = json!({
            "schema_version": 1,
            "session": {"started": started, "host": "magisk_backend"},
        });
        if let Ok(response) = status
            && response.get("outcome").and_then(Value::as_str) == Some("success")
            && let Some(result) = response.get("result")
        {
            snapshot["status"] = result.clone();
        }
        snapshot
    }

    /// The S-SEC-005 fault files as stored, for the frontend's diagnostics export to validate.
    fn fault_files(&self) -> Value {
        let mut files = serde_json::Map::new();
        for role in ["runtime", "host", "supervisor", "maintenance"] {
            let path = self.base.join("diagnostics").join(format!("{role}.json"));
            let read = fs::File::open(&path).and_then(|file| {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(
                    &mut std::io::Read::take(file, FAULT_FILE_LIMIT_BYTES + 1),
                    &mut bytes,
                )?;
                Ok(bytes)
            });
            let entry = match read {
                Ok(bytes) if bytes.len() as u64 <= FAULT_FILE_LIMIT_BYTES => {
                    match String::from_utf8(bytes) {
                        Ok(content) => json!({"content": content}),
                        Err(_) => json!({"status": "corrupt"}),
                    }
                }
                Ok(_) => json!({"status": "corrupt"}),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    json!({"status": "missing"})
                }
                Err(_) => json!({"status": "unreadable"}),
            };
            files.insert(role.to_owned(), entry);
        }
        Value::Object(files)
    }

    fn maintenance_state(&self) -> Result<Value, DomainError> {
        let blocker = self.store.maintenance_blocker()?;
        let cleanup =
            persistence::guard_cleanup_verified(&self.base, &read_boot_id()?, &ProcFacts)?;
        Ok(json!({
            "schema_version": 1,
            "blocker": blocker.token(),
            "cleanup": if cleanup { "verified" } else { "unverified" },
        }))
    }

    /// Empties the store into a fresh generation of this same host, then starts that host. A
    /// live host is reset only once it holds no work; without one, only a corrupt store or owner
    /// qualifies.
    fn reset_runtime_data(&self) -> Value {
        let mut slot = self.slot();
        let reset = (|| -> Result<(), DomainError> {
            if let Some(host) = slot.host.as_ref() {
                let owner = self.store.read_owner()?;
                host.record_reset_intent(&reset_intent_for(&owner)?)?;
                if let Some(host) = slot.host.take() {
                    host.shutdown();
                }
            } else {
                let cleanup =
                    persistence::guard_cleanup_verified(&self.base, &read_boot_id()?, &ProcFacts)?;
                match self.store.maintenance_blocker()? {
                    MaintenanceBlocker::OwnerCorrupt => {
                        self.store.reset_malformed_owner(
                            new_uuid()?,
                            RuntimeHost::MagiskBackend,
                            cleanup,
                        )?;
                        return Ok(());
                    }
                    MaintenanceBlocker::StoreCorrupt => {
                        let owner = self.store.read_owner()?;
                        self.store.record_corrupt_store_reset_intent(
                            &reset_intent_for(&owner)?,
                            cleanup,
                        )?;
                    }
                    MaintenanceBlocker::None
                        if !self.base.join("runtime-reset-intent.json").exists() =>
                    {
                        return Err(DomainError::new(
                            ErrorCode::HostTransitionPending,
                            "reset needs the started Runtime or a corrupt store",
                        ));
                    }
                    MaintenanceBlocker::None => {}
                }
            }
            await_live_lock_release(&self.base)?;
            let cleanup =
                persistence::guard_cleanup_verified(&self.base, &read_boot_id()?, &ProcFacts)?;
            self.store.recover_confirmed_reset(cleanup).map(|_| ())
        })();
        if let Err(error) = reset {
            return error_payload(&error);
        }
        slot.failures = 0;
        self.activate(&mut slot);
        match &slot.failure {
            None => json!({"reset": true}),
            Some(error) => error_payload(error),
        }
    }

    /// Settles the executions a lost instance left running, which keep this host from starting,
    /// then starts it. Refused while the host is started, since its executions are not stranded.
    fn clear_stranded_executions(&self) -> Value {
        let mut slot = self.slot();
        if slot.host.is_some() {
            return error_payload(&DomainError::new(
                ErrorCode::StaleAuthority,
                "the started Runtime owns its executions",
            ));
        }
        let cleared = runtime::AutomationClock::wall(&runtime::BoottimeClock).and_then(
            |(ended_at, now_ms)| {
                persistence::clear_stranded_executions(
                    &self.base,
                    &ended_at,
                    now_ms,
                    STRANDED_CLEAR_WAIT,
                )
            },
        );
        match cleared {
            Ok(cleared) => {
                slot.failures = 0;
                self.activate(&mut slot);
                json!({"cleared": cleared})
            }
            Err(error) => error_payload(&error),
        }
    }

    /// The started Runtime's submitter: the agent's way into the Runtime tools.
    fn submitter(&self) -> Result<crate::magisk_host::HostSubmitter, DomainError> {
        self.slot()
            .host
            .as_ref()
            .map(MagiskHost::submitter)
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::CapabilityUnavailable,
                    "Magisk Runtime is not started",
                )
            })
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

struct ActiveWakeSocket(PathBuf);

impl ActiveWakeSocket {
    fn bind(
        base: &Path,
        recycle: Arc<Recycle>,
        on_wake: impl Fn(u8) + Send + 'static,
    ) -> Result<Self, DomainError> {
        let path = base.join(ACTIVE_DAEMON_WAKE_SOCKET);
        let mut result = UnixDatagram::bind(&path);
        if result
            .as_ref()
            .is_err_and(|error| error.kind() == io::ErrorKind::AddrInUse)
        {
            let stale = fs::symlink_metadata(&path)
                .is_ok_and(|metadata| metadata.file_type().is_socket())
                && UnixDatagram::unbound()
                    .and_then(|probe| probe.connect(&path))
                    .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused);
            if stale {
                fs::remove_file(&path).map_err(|error| {
                    DomainError::os(
                        ErrorCode::IoError,
                        "cannot remove stale wake socket",
                        &error,
                    )
                })?;
                result = UnixDatagram::bind(&path);
            }
        }
        let socket = result.map_err(|error| {
            DomainError::os(
                ErrorCode::IoError,
                "cannot listen for forwarded App wakes",
                &error,
            )
        })?;
        let guard = Self(path);
        thread::Builder::new()
            .name("daemon-app-wake".to_owned())
            .spawn(move || {
                let mut byte = [0];
                loop {
                    match socket.recv(&mut byte) {
                        Ok(1) => on_wake(byte[0]),
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            eprintln!("harnessgeekd: App wake receiver failed: {error}");
                            recycle.request();
                            break;
                        }
                    }
                }
            })
            .map_err(|error| {
                DomainError::os(ErrorCode::IoError, "cannot start App wake receiver", &error)
            })?;
        Ok(guard)
    }
}

impl Drop for ActiveWakeSocket {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("harnessgeekd: cannot remove App wake socket: {error}");
        }
    }
}

fn watch_modules(module: &Path, recycle: Arc<Recycle>) -> Result<(), DomainError> {
    fn name(path: &Path) -> Result<CString, DomainError> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| DomainError::invalid("module watch path contains NUL"))
    }

    const MASK: u32 = libc::IN_ATTRIB
        | libc::IN_CREATE
        | libc::IN_CLOSE_WRITE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    let directory = module
        .parent()
        .ok_or_else(|| DomainError::invalid("module has no parent"))?;
    let modules = [
        name(&directory.join(ModuleIdentity::stable().module_id))?,
        name(&directory.join(ModuleIdentity::debug().module_id))?,
    ];
    let directory = name(directory)?;
    let descriptor = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if descriptor < 0 {
        return Err(DomainError::os(
            ErrorCode::IoError,
            "cannot initialize module watcher",
            &io::Error::last_os_error(),
        ));
    }
    let mut events = unsafe { fs::File::from_raw_fd(descriptor) };
    if unsafe { libc::inotify_add_watch(descriptor, directory.as_ptr(), MASK) } < 0 {
        return Err(DomainError::os(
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
    update_watches(descriptor).map_err(|error| {
        DomainError::os(ErrorCode::IoError, "cannot watch module files", &error)
    })?;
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
        .map_err(|error| {
            DomainError::os(ErrorCode::IoError, "cannot start module watcher", &error)
        })?;
    Ok(())
}

#[derive(Default)]
struct IdlePeriod(Option<((u64, u64), Duration)>);

impl IdlePeriod {
    fn observe(
        &mut self,
        now: Duration,
        revisions: Option<(u64, u64)>,
        grace: Duration,
    ) -> Option<(u64, u64)> {
        let Some(revisions) = revisions else {
            self.0 = None;
            return None;
        };
        let (observed, since) = self.0.get_or_insert((revisions, now));
        if *observed != revisions {
            (*observed, *since) = (revisions, now);
        }
        (now.saturating_sub(*since) >= grace).then_some(revisions)
    }

    fn restart(&mut self, now: Duration, revisions: (u64, u64)) {
        self.0 = Some((revisions, now));
    }

    fn remaining(&self, now: Duration, grace: Duration) -> Option<Duration> {
        self.0
            .map(|(_, since)| grace.saturating_sub(now.saturating_sub(since)))
    }
}

/// Creates the daemon's root-only state directory and, on first start, a store this host owns.
/// The Runtime as the agent reaches it; it follows the host across reactivations.
struct DaemonRuntime {
    daemon: Weak<Daemon>,
    frontend: Arc<ReverseFrontend>,
}

impl DaemonRuntime {
    fn daemon(&self) -> Result<Arc<Daemon>, DomainError> {
        self.daemon
            .upgrade()
            .ok_or_else(|| DomainError::new(ErrorCode::InternalError, "the daemon has ended"))
    }
}

struct AgentScreenLease(runtime::ScreenPermit);

impl agent::tools::ScreenLease for AgentScreenLease {
    fn id(&self) -> &UuidV4 {
        self.0.id()
    }
}

impl RuntimePort for DaemonRuntime {
    fn acquire_screen(
        &self,
    ) -> agent::runner::BoxFuture<'_, Result<Option<Box<dyn agent::tools::ScreenLease>>, DomainError>>
    {
        Box::pin(async move {
            let submitter = self.daemon()?.submitter()?;
            Ok(submitter.acquire_screen().await?.map(|lease| {
                Box::new(AgentScreenLease(lease)) as Box<dyn agent::tools::ScreenLease>
            }))
        })
    }

    fn submit(&self, envelope: Vec<u8>) -> Result<Vec<u8>, DomainError> {
        self.daemon()?.submitter()?.submit_blocking(envelope)
    }

    fn read_image(&self, image_ref: &str) -> Result<(Vec<u8>, String), DomainError> {
        self.daemon()?.submitter()?.read_image(image_ref)
    }

    fn web_search(&self, input: WebSearchInput) -> Result<Vec<WebSearchResult>, DomainError> {
        let _activity = self.frontend.reserve_activity().ok_or_else(|| {
            DomainError::new(
                ErrorCode::CapabilityUnavailable,
                "daemon is ending its idle instance",
            )
        })?;
        self.frontend
            .request(WEB_SEARCH_OPERATION, input, FRONTEND_SEARCH_TIMEOUT, || {
                Ok(true)
            })?
            .ok_or_else(|| {
                DomainError::new(ErrorCode::InternalError, "browser search did not start")
            })
    }
}

struct LinkEvents {
    pusher: Arc<Pusher>,
    notices: NoticeQueue,
}

impl EventPort for LinkEvents {
    fn emit(&self, session: Option<&UuidV4>, seq: u64, event: &str, payload: Value) {
        if matches!(
            event,
            "sessions_changed" | "session_blobs_changed" | "settings_changed"
        ) || (event == "record" && payload["body"]["kind"] == "tool_result")
        {
            self.activity_changed();
        }
        self.pusher.push(session, seq, event, payload);
    }

    fn activity_changed(&self) {
        self.pusher.lifecycle_changed();
    }

    fn notify(&self, notice: SessionNotification) {
        self.notices.enqueue(notice);
    }
}

fn initialize_store(base: &Path) -> Result<StateStore, DomainError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)
        .map_err(|error| {
            DomainError::os(
                ErrorCode::IoError,
                "cannot create the state directory",
                &error,
            )
        })?;
    fs::set_permissions(base, fs::Permissions::from_mode(0o700)).map_err(|error| {
        DomainError::os(
            ErrorCode::IoError,
            "cannot protect the state directory",
            &error,
        )
    })?;
    let store = StateStore::new(base.to_path_buf());
    if !base.join("runtime-owner.json").exists() && !base.join("runtime-state.json").exists() {
        store.initialize(
            &RuntimeOwner {
                schema_version: 1,
                runtime_epoch: new_uuid()?,
                host: RuntimeHost::MagiskBackend,
                host_generation: 1,
            },
            &CanonicalState::default(),
        )?;
    }
    FaultFileStore::initialize_all_by_apk(base)?;
    Ok(store)
}

fn reset_intent_for(owner: &RuntimeOwner) -> Result<RuntimeResetIntent, DomainError> {
    Ok(RuntimeResetIntent {
        schema_version: 1,
        reset_id: new_uuid()?,
        runtime_epoch: owner.runtime_epoch.clone(),
        source_host_generation: owner.host_generation,
        target_host: owner.host,
        target_host_generation: owner.host_generation.checked_add(1).ok_or_else(|| {
            DomainError::new(ErrorCode::ResourceLimit, "host generation exhausted")
        })?,
    })
}

/// Waits a bounded time for the released instance's live lock, so a lingering reference fails the
/// reset explicitly, leaving its intent for the next attempt.
fn await_live_lock_release(base: &Path) -> Result<(), DomainError> {
    let deadline = Instant::now() + LIVE_LOCK_RELEASE_WAIT;
    loop {
        if persistence::FileLock::try_acquire(&base.join("runtime-live.lock"))?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "the released Runtime instance still holds the live lock",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn new_uuid() -> Result<UuidV4, DomainError> {
    UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "UUID generation failed"))
}

fn invalid_payload() -> DomainError {
    DomainError::invalid("invalid frontend request payload")
}

const fn io_error(reason: &'static str) -> DomainError {
    DomainError::new(ErrorCode::IoError, reason)
}

#[cfg(feature = "debug-module")]
pub(crate) const fn build_identity() -> ModuleIdentity {
    ModuleIdentity::debug()
}

#[cfg(not(feature = "debug-module"))]
pub(crate) const fn build_identity() -> ModuleIdentity {
    ModuleIdentity::stable()
}

type RuntimeIdleActivity = Result<(Option<u64>, Vec<&'static str>), DomainError>;

fn resolve_lifecycle_activity(
    app_visible: bool,
    frontend_revision: u64,
    mut reasons: Vec<&'static str>,
    runtime: Option<RuntimeIdleActivity>,
) -> (Option<(u64, u64)>, LifecycleSnapshot) {
    let runtime_revision = match runtime {
        None => None,
        Some(Ok((revision, runtime_reasons))) => {
            reasons.extend(runtime_reasons);
            revision
        }
        Some(Err(error)) => {
            eprintln!(
                "harnessgeekd: cannot check background activity: {}",
                error.reason
            );
            None
        }
    };
    let working = !reasons.is_empty();
    let revision = runtime_revision
        .filter(|_| !working && !app_visible)
        .map(|runtime_revision| (frontend_revision, runtime_revision));
    let snapshot = LifecycleSnapshot {
        state: if working { "working" } else { "standby" },
        reasons,
        app_visible,
    };
    (revision, snapshot)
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
        let wake =
            ActiveWakeSocket::bind(&directory, Arc::clone(&recycle), move |_| on_app.changed())
                .unwrap();
        assert!(ActiveWakeSocket::bind(&directory, Arc::clone(&recycle), |_| {}).is_err());
        UnixDatagram::unbound()
            .unwrap()
            .send_to(
                &[DAEMON_APP_WAKE],
                directory.join(ACTIVE_DAEMON_WAKE_SOCKET),
            )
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
        let mut observe = |seconds, revisions| {
            idle.observe(Duration::from_secs(seconds), revisions, APP_IDLE_PERIOD)
        };
        assert_eq!(observe(10, Some((0, 1))), None);
        assert_eq!(observe(69, Some((0, 1))), None);
        assert_eq!(observe(70, Some((1, 1))), None);
        assert_eq!(observe(130, Some((1, 2))), None);
        assert_eq!(observe(189, Some((1, 2))), None);
        assert_eq!(observe(190, Some((1, 2))), Some((1, 2)));
        assert_eq!(observe(191, None), None);
        assert_eq!(observe(260, Some((1, 2))), None);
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
        let (revision, snapshot) =
            resolve_lifecycle_activity(true, 7, Vec::new(), Some(Ok((Some(9), Vec::new()))));
        assert_eq!(revision, None);
        assert_eq!(snapshot.state, "standby");
        assert!(snapshot.reasons.is_empty());

        let (revision, snapshot) = resolve_lifecycle_activity(
            true,
            7,
            vec!["frontend_request"],
            Some(Ok((None, vec!["runtime_tasks"]))),
        );
        assert_eq!(revision, None);
        assert_eq!(snapshot.state, "working");
        assert_eq!(snapshot.reasons, vec!["frontend_request", "runtime_tasks"]);

        let (revision, snapshot) =
            resolve_lifecycle_activity(false, 7, Vec::new(), Some(Ok((Some(9), Vec::new()))));
        assert_eq!(revision, Some((7, 9)));
        assert_eq!(snapshot.state, "standby");
    }

    #[test]
    fn background_grace_and_screenshot_wake_rounding() {
        let mut idle = IdlePeriod::default();
        let revision = Some((1, 2));
        assert_eq!(
            idle.observe(Duration::from_secs(100), revision, BACKGROUND_IDLE_PERIOD),
            None
        );
        assert_eq!(
            idle.observe(Duration::from_secs(104), revision, BACKGROUND_IDLE_PERIOD),
            None
        );
        assert_eq!(
            idle.observe(Duration::from_secs(105), revision, BACKGROUND_IDLE_PERIOD),
            revision
        );
        let exact_hour = SystemTime::UNIX_EPOCH + SCREENSHOT_WAKE_INTERVAL;
        assert_eq!(
            crate::timestamp_ms(exact_hour, SCREENSHOT_WAKE_INTERVAL),
            Some(3_600_000)
        );
        assert_eq!(
            crate::timestamp_ms(
                exact_hour + Duration::from_nanos(1),
                SCREENSHOT_WAKE_INTERVAL
            ),
            Some(7_200_000)
        );
    }
}
