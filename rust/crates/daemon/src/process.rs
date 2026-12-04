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
    wake_lock::WakeLock,
};
use agent::{
    host::{AgentHost, EventPort},
    tools::RuntimePort,
};
use chrono::{SecondsFormat, Utc};
use contract::{
    ErrorCode, RuntimeHost, SessionNotification, UuidV4, WEB_SEARCH_OPERATION, WebSearchInput,
    WebSearchResult,
};
use domain::{
    DAEMON_IDLE_EXIT, DAEMON_NEXT_DUE_PREFIX, DAEMON_READY_LINE, DaemonStart, DomainError,
};
use persistence::{
    CanonicalState, FaultFileStore, MaintenanceBlocker, RuntimeOwner, RuntimeResetIntent,
    StateStore,
};
use runtime::{AutomationClock, BoottimeClock, OUTPUT_FILE_LIFETIME, OutputFiles};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

/// The main loop's period: how soon a newly opened frontend is connected.
const TICK: Duration = Duration::from_secs(1);
const IDLE_PERIOD: Duration = Duration::from_secs(60);
const FRONTEND_SEARCH_TIMEOUT: Duration = Duration::from_secs(20);
/// How often the host's facts (helper, module, quarantine) are observed again.
const REFRESH_EVERY: Duration = Duration::from_secs(5);
const TEMPORARY_FILE_SWEEP_EVERY: Duration = Duration::from_secs(5 * 60);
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
    let next_due = Arc::new(Daemon::discover()?).run()?;
    if let Some(due) = next_due {
        write_startup_line(&format!("{DAEMON_NEXT_DUE_PREFIX}{due}"))?;
    }
    Ok(())
}

fn write_startup_line(line: &str) -> Result<(), DomainError> {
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

struct Daemon {
    identity: ModuleIdentity,
    module_root: PathBuf,
    base: PathBuf,
    sdk_int: u32,
    store: Arc<StateStore>,
    recycle: Arc<Recycle>,
    host: Mutex<HostSlot>,
    frontend_connected: AtomicBool,
    pusher: Arc<Pusher>,
    agent: OnceLock<Arc<AgentHost>>,
}

struct HostSlot {
    host: Option<MagiskHost>,
    observation: Option<ModuleObservation>,
    failure: Option<DomainError>,
    failures: usize,
    retry_at: Instant,
    refreshed_at: Instant,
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
        Ok(Self {
            identity,
            module_root,
            base,
            sdk_int,
            store,
            recycle: Arc::default(),
            host: Mutex::new(HostSlot {
                host: None,
                observation: None,
                failure: None,
                failures: 0,
                retry_at: Instant::now(),
                refreshed_at: Instant::now(),
            }),
            frontend_connected: AtomicBool::new(false),
            pusher: Arc::default(),
            agent: OnceLock::new(),
        })
    }

    fn run(self: Arc<Self>) -> Result<Option<i64>, DomainError> {
        let mut wake_lock = WakeLock::new(self.identity);
        let mut lock_failed = false;
        update_wake_lock(&mut wake_lock, true, &mut lock_failed);
        let daemon = Arc::downgrade(&self);
        let frontend = Arc::new(ReverseFrontend::new(
            self.identity,
            Arc::clone(&self.pusher),
        ));
        let notices = NoticeQueue::start(Arc::clone(&frontend), move |notice| {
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
        self.maintain_host();
        write_startup_line(DAEMON_READY_LINE)?;
        let identity = self.identity;
        if let Err(error) = thread::Builder::new()
            .name("grant-frontend-notif".to_owned())
            .spawn(move || {
                if let Err(error) = grant_frontend_permission(identity) {
                    eprintln!(
                        "harnessgeekd: cannot grant frontend notification permission: {}",
                        error.reason
                    );
                }
            })
        {
            eprintln!("harnessgeekd: cannot start frontend notification permission check: {error}");
        }
        let mut idle = IdlePeriod::default();
        let mut last_lifecycle: Option<LifecycleSnapshot> = None;
        let mut next_file_sweep = Instant::now();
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
            if Instant::now() >= next_file_sweep {
                if let Err(error) = agent.expire_screenshots() {
                    eprintln!("harnessgeekd: cannot expire screenshots: {error}");
                }
                self.remove_expired_outputs();
                next_file_sweep = Instant::now() + TEMPORARY_FILE_SWEEP_EVERY;
            }
            self.maintain_host();
            self.connect_frontend();
            let (work, revision, lifecycle) = self.lifecycle_activity();
            if last_lifecycle.as_ref() != Some(&lifecycle) {
                eprintln!("{}", lifecycle.format_line(&Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)));
                last_lifecycle = Some(lifecycle);
            }
            update_wake_lock(&mut wake_lock, work, &mut lock_failed);
            if let Some((front, runtime)) = idle.observe(
                Duration::from_millis(BoottimeClock.boot_millis()?),
                revision,
            ) && let Some(next_due) = self.try_idle_exit(front, runtime)
            {
                return Ok(next_due);
            }
            self.recycle.sleep(TICK);
        }
    }

    fn lifecycle_activity(&self) -> (bool, Option<(u64, u64)>, LifecycleSnapshot) {
        let frontend = self.pusher.activity_snapshot();
        let mut reasons = Vec::new();
        if frontend.visible {
            reasons.push("app_visible");
        }
        if frontend.running != 0 {
            reasons.push("frontend_request");
        }
        if let Some(agent) = self.agent.get() {
            agent.activity_reasons(&mut reasons);
        }
        let agent_busy = self
            .agent
            .get()
            .is_some_and(|agent| agent.keeps_daemon_active());
        resolve_lifecycle_activity(
            frontend.visible,
            frontend.running != 0,
            frontend.revision,
            reasons,
            agent_busy,
            || self.slot().host.as_ref().map(MagiskHost::idle_activity),
        )
    }

    fn remove_expired_outputs(&self) -> Option<SystemTime> {
        let age = OUTPUT_FILE_LIFETIME - TEMPORARY_FILE_SWEEP_EVERY;
        match OutputFiles::new(&self.base).remove_expired(SystemTime::now(), age) {
            Ok(next) => next,
            Err(error) => {
                eprintln!("harnessgeekd: cannot expire output files: {error}");
                Some(SystemTime::now() + TEMPORARY_FILE_SWEEP_EVERY)
            }
        }
    }

    fn try_idle_exit(&self, frontend: u64, runtime: u64) -> Option<Option<i64>> {
        let mut slot = self.slot();
        let host = slot.host.as_ref()?;
        let idle = match host.lock_idle(runtime) {
            Ok(idle) => idle?,
            Err(error) => {
                eprintln!("harnessgeekd: cannot confirm idle exit: {}", error.reason);
                return None;
            }
        };
        if self
            .agent
            .get()
            .is_some_and(|agent| agent.keeps_daemon_active())
            || !self.pusher.begin_idle_shutdown(frontend)
        {
            return None;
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
            .into_iter()
            .chain(self.remove_expired_outputs())
            .filter_map(|due| due.duration_since(std::time::UNIX_EPOCH).ok())
            .filter_map(|due| i64::try_from(due.as_nanos().div_ceil(1_000_000)).ok())
            .min();
        let next_due = host.next_due().into_iter().chain(expiry_ms).min();
        host.shutdown();
        drop(idle);
        Some(next_due)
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
        if now.duration_since(slot.refreshed_at) < REFRESH_EVERY {
            return;
        }
        slot.refreshed_at = now;
        // Only the module's presence is rechecked: its version was checked at start, and a
        // module that cannot be read for a moment keeps the state it had.
        let observation = match observe_module(&self.module_root, &self.identity) {
            Ok(observation) => observation,
            Err(error) => {
                eprintln!(
                    "harnessgeekd: module observation failed: {:?} {}",
                    error.code, error.reason
                );
                return;
            }
        };
        let module_ready = observation.presence(&self.identity).is_ok();
        slot.observation = Some(observation);
        if let Some(host) = slot.host.as_mut()
            && let Err(error) =
                host.refresh_runtime_facts(&self.module_root, self.sdk_int, module_ready)
        {
            eprintln!(
                "harnessgeekd: runtime fact refresh failed: {:?} {}",
                error.code, error.reason
            );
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
                    agent: self.agent.get().map(Arc::downgrade).unwrap_or_default(),
                },
            )
        })();
        match activated {
            Ok(host) => {
                slot.host = Some(host);
                slot.failure = None;
                slot.failures = 0;
                slot.refreshed_at = Instant::now();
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

#[derive(Default)]
struct IdlePeriod(Option<((u64, u64), Duration)>);

impl IdlePeriod {
    fn observe(&mut self, now: Duration, revisions: Option<(u64, u64)>) -> Option<(u64, u64)> {
        let Some(revisions) = revisions else {
            self.0 = None;
            return None;
        };
        let (observed, since) = self.0.get_or_insert((revisions, now));
        if *observed != revisions {
            (*observed, *since) = (revisions, now);
        }
        (now.saturating_sub(*since) >= IDLE_PERIOD).then_some(revisions)
    }
}

fn update_wake_lock(wake_lock: &mut WakeLock, required: bool, failed: &mut bool) {
    match wake_lock.set(required) {
        Ok(()) => *failed = false,
        Err(error) if !*failed => {
            eprintln!("harnessgeekd: cannot update wake lock: {error}");
            *failed = true;
        }
        Err(_) => {}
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
        self.pusher.push(session, seq, event, payload);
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

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn idle_requires_sixty_seconds_without_new_frontend_or_runtime_activity() {
        let mut idle = IdlePeriod::default();
        let mut observe =
            |seconds, revisions| idle.observe(Duration::from_secs(seconds), revisions);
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
            reasons: vec!["app_visible", "runtime_network_watch"],
            app_visible: true,
        };
        assert_eq!(
            snapshot.format_line("2026-12-04T06:00:00.123Z"),
            "2026-12-04T06:00:00.123Z harnessgeekd: lifecycle state=working reasons=[app_visible,runtime_network_watch] app_visible=true"
        );
    }

    #[test]
    fn b4_active_lifecycle_skips_runtime_store_polling() {
        let mut polled = 0_usize;
        let (work, revision, snapshot) = resolve_lifecycle_activity(
            true,
            false,
            7,
            vec!["app_visible"],
            false,
            || {
                polled += 1;
                Some(Ok((Some(1), Vec::new())))
            },
        );
        assert!(work);
        assert_eq!(revision, None);
        assert_eq!(polled, 0);
        assert_eq!(snapshot.state, "working");
        assert_eq!(snapshot.reasons, vec!["app_visible"]);

        let (work, revision, snapshot) = resolve_lifecycle_activity(
            false,
            false,
            7,
            Vec::new(),
            true,
            || {
                polled += 1;
                Some(Ok((Some(1), Vec::new())))
            },
        );
        assert!(work);
        assert_eq!(revision, None);
        assert_eq!(polled, 0);

        let (work, revision, idle_snap) = resolve_lifecycle_activity(
            false,
            false,
            7,
            Vec::new(),
            false,
            || {
                polled += 1;
                Some(Ok((Some(9), Vec::new())))
            },
        );
        assert!(!work);
        assert_eq!(revision, Some((7, 9)));
        assert_eq!(polled, 1);
        assert_eq!(idle_snap.state, "idle");
        assert_eq!(snapshot.state, "working");
    }
}

fn resolve_lifecycle_activity(
    app_visible: bool,
    frontend_running: bool,
    frontend_revision: u64,
    mut reasons: Vec<&'static str>,
    agent_busy: bool,
    query_runtime: impl FnOnce() -> Option<Result<(Option<u64>, Vec<&'static str>), DomainError>>,
) -> (bool, Option<(u64, u64)>, LifecycleSnapshot) {
    if app_visible || frontend_running || agent_busy {
        return (
            true,
            None,
            LifecycleSnapshot {
                state: "working",
                reasons,
                app_visible,
            },
        );
    }
    let (work, revision) = match query_runtime() {
        None => {
            reasons.push("host_unactivated");
            (false, None)
        }
        Some(Ok((Some(revision), runtime_reasons))) => {
            reasons.extend(runtime_reasons);
            (false, Some((frontend_revision, revision)))
        }
        Some(Ok((None, runtime_reasons))) => {
            reasons.extend(runtime_reasons);
            (true, None)
        }
        Some(Err(error)) => {
            reasons.push("runtime_check_failed");
            eprintln!(
                "harnessgeekd: cannot check background activity: {}",
                error.reason
            );
            (true, None)
        }
    };
    let state = if work { "working" } else { "idle" };
    let snapshot = LifecycleSnapshot {
        state,
        reasons,
        app_visible,
    };
    (work, revision, snapshot)
}
