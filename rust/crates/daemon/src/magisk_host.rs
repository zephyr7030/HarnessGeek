use crate::{
    HelperFamily, HelperHello, HelperRegistry, ModuleIdentity, ModuleObservation, SourceGeneration,
    android::{HelperConnection, HelperPort, run_clipboard_child},
    automation_wake::{AlarmDelivery, SupervisorAlarmWake},
    magisk_guard_recovery::{
        FilesystemMagiskGuardRecovery, ProcFacts, execute_guard_recovery, probe_root_guard,
        read_boot_id, read_start_ticks,
    },
    recycle::{CleanupWatch, Recycle},
    unix_transport::{peer_uid, receive_json},
};
use chrono::{SecondsFormat, Utc};
use common::SUPERVISOR_ALARM_ENV;
use contract::{
    ContextStatus, ErrorCode, UuidV4,
};
use domain::DomainError;
use persistence::{
    JsonPersistencePort, LifetimeLease, RuntimeLive, RuntimeOwner, StateStore,
    await_guard_recovery_plan,
};
use std::{
    fs, io,
    os::fd::AsRawFd,
    os::unix::fs::{FileTypeExt, PermissionsExt},
    os::unix::net::{UnixListener, UnixStream},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicI64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) use crate::VERSION_CODE;

pub(crate) struct MagiskHost {
    submitter: HostSubmitter,
    store: Arc<StateStore>,
    lease: Arc<LifetimeLease>,
    instance_id: UuidV4,
    helper: Arc<FrameworkProvider>,
    framework_configured: bool,
    guard_ready: bool,
    module_ready: bool,
    wake_alarm_ready: bool,
    next_due: Arc<AtomicI64>,
    async_runtime: tokio::runtime::Runtime,
}

/// The one path from a public request to this host's Core.
#[derive(Clone)]
pub(crate) struct HostSubmitter {
    store: Arc<StateStore>,
    lease: Arc<LifetimeLease>,
    handle: tokio::runtime::Handle,
    tools: Arc<crate::tools::Tools>,
}

impl HostSubmitter {
    async fn submit(&self, encoded: Vec<u8>) -> Result<Vec<u8>, DomainError> {
        self.store.validate_lease(&self.lease)?;
        let response = match runtime::decode_public(&encoded) {
            Ok((request, operation)) => {
                let tools = Arc::clone(&self.tools);
                tokio::task::spawn_blocking(move || {
                    tools.call(request.request_id, &operation, &request.payload)
                })
                .await
                .map_err(|_| {
                    DomainError::new(ErrorCode::InternalError, "a tool call ended unexpectedly")
                })?
            }
            Err(error) => *error,
        };
        serde_json::to_vec(&response).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "tool response encoding failed")
        })
    }

    /// Waits until the screen is free and holds it for an agent turn.
    pub(crate) async fn acquire_screen(
        &self,
    ) -> Result<Arc<crate::screen::ScreenPermit>, DomainError> {
        self.tools.screen.input.hold().await
    }

    /// The bytes and MIME type of one of this host's image artifacts (a screenshot).
    pub(crate) fn read_image(&self, image_ref: &str) -> Result<(Vec<u8>, String), DomainError> {
        if let Ok((bytes, mime)) = crate::tools::artifacts::read(self.tools.base(), image_ref) {
            return Ok((bytes, mime.to_owned()));
        }
        let artifacts =
            persistence::ArtifactStore::new(Arc::clone(&self.store), Arc::clone(&self.lease));
        let metadata = artifacts.metadata(image_ref)?;
        let mime = metadata
            .mime
            .ok_or_else(|| DomainError::new(ErrorCode::IoError, "the image has no MIME type"))?;
        Ok((artifacts.open(image_ref)?, mime))
    }

    /// Submits one public envelope from a thread outside this host's reactor.
    pub(crate) fn submit_blocking(&self, encoded: Vec<u8>) -> Result<Vec<u8>, DomainError> {
        let submitter = self.clone();
        self.handle
            .block_on(
                self.handle
                    .spawn(async move { submitter.submit(encoded).await }),
            )
            .map_err(|_| {
                DomainError::new(ErrorCode::InternalError, "Magisk Runtime submission ended")
            })?
    }
}

const HELPER_IDLE_PERIOD: Duration = Duration::from_secs(30);

pub(crate) struct HostServices {
    pub recycle: Arc<crate::recycle::Recycle>,
    pub alarm: Arc<AlarmDelivery>,
    pub agent: std::sync::Weak<agent::host::AgentHost>,
}

impl MagiskHost {
    pub(crate) fn activate(
        store: Arc<StateStore>,
        module_root: &Path,
        canonical_base: &Path,
        sdk_int: u32,
        owner: RuntimeOwner,
        services: HostServices,
    ) -> Result<Self, DomainError> {
        let instance_id = new_uuid()?;
        let boot_id = read_boot_id()?;
        let live = RuntimeLive {
            runtime_epoch: owner.runtime_epoch.clone(),
            host: owner.host,
            host_generation: owner.host_generation,
            runtime_instance_id: instance_id.clone(),
            boot_id: boot_id.clone(),
            pid: std::process::id(),
            start_ticks: read_start_ticks(Path::new("/proc/self/stat"))?,
        };
        let lease = Arc::new(store.acquire_lifetime(live)?);
        let state = store.load(&lease)?;
        let recovery = await_guard_recovery_plan(
            &state,
            &instance_id,
            &boot_id,
            &persistence::GuardProofDirectory::new(canonical_base),
            &ProcFacts,
        )?;
        let recovery = if lease.prior_boot_ended() {
            recovery.after_reboot()
        } else {
            recovery
        };
        let mut guard_ready = recovery.guards_are_clean()
            && probe_root_guard(
                canonical_base,
                &module_root.join("bin/harnessgeek-exec-guard"),
                lease.live(),
            )
            .unwrap_or(false);
        let wake_alarm_ready =
            std::env::var_os(SUPERVISOR_ALARM_ENV).is_some_and(|value| value == "1");
        let framework_configured = crate::framework_jar(module_root, sdk_int).is_file();
        let helper = Arc::new(FrameworkProvider {
            module_root: module_root.to_path_buf(),
            sdk_int,
            recycle: Arc::clone(&services.recycle),
            state: StdMutex::new(FrameworkSlot {
                permitted: framework_configured && guard_ready,
                generation: SourceGeneration::initial(),
                active: None,
            }),
        });
        let cleanup_watch = CleanupWatch::new(
            Arc::clone(&store),
            Arc::clone(&lease),
            canonical_base.to_path_buf(),
            boot_id.clone(),
            Arc::clone(&services.recycle),
        );
        // Guards this start found unsettled may still write their verdicts.
        if !recovery.guards_are_clean() {
            cleanup_watch.start();
        }
        // A start that fails past here must not leave the watch holding this instance's lease.
        let stop_watch = crate::recycle::StopWatchOnFailure::new(cleanup_watch.clone());
        let async_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "Runtime executor failed"))?;
        let now = Utc::now();
        let terminal_at_ms = u64::try_from(now.timestamp_millis())
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "system time is invalid"))?;
        if !recovery.prior_instances().is_empty() && !recovery.guards_are_clean() {
            return Err(DomainError::new(ErrorCode::IoError, "prior execution cleanup is unverified"));
        }
        runtime::settle_legacy_work(
            &JsonPersistencePort::new(Arc::clone(&store), Arc::clone(&lease)),
            recovery.prior_instances(),
            &now.to_rfc3339_opts(SecondsFormat::Millis, true),
            terminal_at_ms,
        )?;
        let mut mechanics = FilesystemMagiskGuardRecovery::new(canonical_base, &store, &lease);
        if let Err(error) = execute_guard_recovery(&recovery, &mut mechanics) {
            guard_ready = false;
            helper.maintain(false);
            eprintln!("harnessgeekd: legacy guard recovery failed: {}", error.reason);
        }
        let next_due = Arc::new(AtomicI64::new(0));
        let tools = Arc::new(crate::tools::Tools::new(
            canonical_base.to_path_buf(),
            HelperPort::new(Arc::clone(&helper)),
            crate::framework_jar(module_root, sdk_int),
            crate::tools::context::status(sdk_int, owner.host_generation),
            {
                let recycle = Arc::clone(&services.recycle);
                Box::new(move || recycle.changed())
            },
            start_agent(services.agent),
            async_runtime.handle().clone(),
        ));
        // Startup work is admitted before the daemon releases the supervisor's wake source.
        let mut scheduler = crate::tools::automation::Scheduler::new(
            Arc::clone(&tools),
            wake_alarm_ready.then(|| {
                SupervisorAlarmWake::new(Arc::clone(&services.alarm), Arc::clone(&next_due))
            }),
            HelperPort::new(Arc::clone(&helper)),
        );
        scheduler.pass();
        tools.automations.publish_ready(&tools);
        async_runtime.spawn(scheduler.run());
        stop_watch.disarm();
        let submitter = HostSubmitter {
            store: Arc::clone(&store),
            lease: Arc::clone(&lease),
            handle: async_runtime.handle().clone(),
            tools,
        };
        Ok(Self {
            submitter,
            store,
            lease,
            instance_id,
            helper,
            framework_configured,
            guard_ready,
            module_ready: true,
            wake_alarm_ready,
            next_due,
            async_runtime,
        })
    }

    pub(crate) fn instance_id(&self) -> &UuidV4 {
        &self.instance_id
    }

    pub(crate) fn submitter(&self) -> HostSubmitter {
        self.submitter.clone()
    }

    pub(crate) fn status(&self) -> &ContextStatus {
        self.submitter.tools.status()
    }

    pub(crate) fn activity(&self) -> Vec<&'static str> {
        self.submitter.tools.activity()
    }

    pub(crate) fn close_if_idle(&self, confirm: impl FnOnce() -> bool) -> Option<bool> {
        self.submitter.tools.close_if_idle(confirm)
    }

    pub(crate) fn wake_alarm_ready(&self) -> bool {
        self.wake_alarm_ready
    }

    pub(crate) fn next_due(&self) -> Option<i64> {
        let timestamp = self.next_due.load(Ordering::Acquire);
        (timestamp > 0).then_some(timestamp)
    }

    pub(crate) fn guard_ready(&self) -> bool {
        self.guard_ready
    }

    /// Whether the module is still installed and enabled; root work stops when it is not.
    pub(crate) fn module_ready(&self) -> bool {
        self.module_ready
    }

    pub(crate) fn helper_ready(&self) -> bool {
        self.helper.state().active.is_some()
    }

    /// Records the old store's reset intent under this instance's lease.
    pub(crate) fn record_reset_intent(
        &self,
        intent: &persistence::RuntimeResetIntent,
    ) -> Result<(), DomainError> {
        self.store.record_reset_intent(&self.lease, intent, true, self.guard_ready)
    }

    /// Ends this instance: its reactor stops first so no Task still holds the lease, which is
    /// released with the last reference.
    pub(crate) fn shutdown(self) {
        let Self {
            helper,
            submitter,
            lease,
            async_runtime,
            ..
        } = self;
        helper.stop();
        drop(submitter);
        async_runtime.shutdown_timeout(Duration::from_secs(5));
        drop(lease);
    }

    pub(crate) fn next_fact_retry(&self) -> Option<Instant> {
        self.helper.idle_deadline()
    }

    pub(crate) fn refresh_runtime_facts(&mut self, module_ready: bool) {
        self.module_ready = module_ready;
        if !module_ready {
            self.guard_ready = false;
        }
        self.helper
            .maintain(self.framework_configured && module_ready && self.guard_ready);
    }
}

pub(crate) fn observe_module(
    module_root: &Path,
    identity: &ModuleIdentity,
) -> Result<ModuleObservation, DomainError> {
    let stable = Path::new("/data/adb/modules/harnessgeek");
    let debug = Path::new("/data/adb/modules/harnessgeek_debug");
    let property = parse_module_property(&module_root.join("module.prop"), identity)?;
    Ok(ModuleObservation {
        stable_present: stable.is_dir() && !stable.join("remove").exists(),
        debug_present: debug.is_dir() && !debug.join("remove").exists(),
        enabled: !module_root.join("disable").exists() && !module_root.join("remove").exists(),
        module_version_code: property,
        daemon_version_code: VERSION_CODE,
    })
}

/// An actual framework request waits for Android's boot-completed boundary.
fn framework_boot_completed() -> bool {
    fixed_property("sys.boot_completed").is_ok_and(|value| value == "1")
}

pub(crate) fn fixed_property(name: &str) -> Result<String, DomainError> {
    let output = Command::new("/system/bin/getprop")
        .arg(name)
        .output()
        .map_err(|_| io_error("cannot read Android property"))?;
    if !output.status.success() {
        return Err(io_error("Android property query failed"));
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| io_error("Android property is empty"))
}

fn parse_module_property(path: &Path, identity: &ModuleIdentity) -> Result<u64, DomainError> {
    let contents = fs::read_to_string(path).map_err(|_| io_error("cannot read module property"))?;
    let mut id = None;
    let mut version_code = None;
    for line in contents.lines() {
        if let Some(value) = line.strip_prefix("id=") {
            id = Some(value);
        }
        if let Some(value) = line.strip_prefix("versionCode=") {
            version_code = value.parse().ok();
        }
    }
    if id != Some(identity.module_id) {
        return Err(DomainError::new(
            ErrorCode::ProtocolIncompatible,
            "module id does not match daemon build",
        ));
    }
    version_code.ok_or_else(|| {
        DomainError::new(ErrorCode::ProtocolIncompatible, "module version is missing")
    })
}

/// Starts an automation's agent step on the agent host.
fn start_agent(agent: std::sync::Weak<agent::host::AgentHost>) -> Box<crate::tools::StartAgent> {
    Box::new(move |name, prompt| {
        agent
            .upgrade()
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::CapabilityUnavailable,
                    "the agent host is unavailable",
                )
            })?
            .start_automation(name, prompt)
            .map(|_| ())
    })
}

struct FrameworkHelper {
    child: Child,
    connection: Arc<HelperConnection>,
    jar: PathBuf,
    socket_path: PathBuf,
}

struct FrameworkHelperLaunch {
    child: Option<Child>,
    socket_path: Option<PathBuf>,
}

impl FrameworkHelperLaunch {
    fn finish(mut self) -> (Child, PathBuf) {
        (
            self.child.take().expect("helper child is present"),
            self.socket_path.take().expect("helper socket is present"),
        )
    }
}

impl Drop for FrameworkHelperLaunch {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(socket_path) = self.socket_path.as_ref() {
            let _ = fs::remove_file(socket_path);
        }
    }
}

impl FrameworkHelper {
    fn start(
        module_root: &Path,
        sdk_int: u32,
        generation: u64,
        recycle: Arc<Recycle>,
    ) -> Result<Self, DomainError> {
        let mut registry = HelperRegistry::new(sdk_int, generation)?;
        let run_directory = module_root.join("run");
        fs::create_dir_all(&run_directory)
            .map_err(|_| io_error("cannot create helper run directory"))?;
        fs::set_permissions(&run_directory, fs::Permissions::from_mode(0o700))
            .map_err(|_| io_error("cannot protect helper run directory"))?;
        let socket_path = run_directory.join(format!("framework-api{sdk_int}.sock"));
        if socket_path.exists() {
            let metadata = fs::symlink_metadata(&socket_path)
                .map_err(|_| io_error("cannot inspect stale helper socket"))?;
            if !metadata.file_type().is_socket() {
                return Err(io_error("helper socket path is not a socket"));
            }
            fs::remove_file(&socket_path)
                .map_err(|_| io_error("cannot remove stale helper socket"))?;
        }
        let listener =
            UnixListener::bind(&socket_path).map_err(|_| io_error("cannot bind helper socket"))?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))
            .map_err(|_| io_error("cannot protect helper socket"))?;
        listener
            .set_nonblocking(true)
            .map_err(|_| io_error("cannot bound helper accept"))?;
        let jar = registry.jar(module_root);
        let listener_fd = listener.as_raw_fd();
        let mut command = Command::new("/system/bin/app_process");
        command
            .env("CLASSPATH", &jar)
            .arg("/system/bin")
            .arg("com.harnessgeek.helper.HarnessGeekFrameworkHelper")
            .arg("3")
            .arg(sdk_int.to_string())
            .arg(generation.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(listener_fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(_) => {
                let _ = fs::remove_file(&socket_path);
                return Err(io_error("cannot launch framework helper"));
            }
        };
        drop(listener);
        let mut launch = FrameworkHelperLaunch {
            child: Some(child),
            socket_path: Some(socket_path),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            let socket_path = launch
                .socket_path
                .as_ref()
                .expect("helper socket is present");
            match UnixStream::connect(socket_path) {
                Ok(stream) => break stream,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                    ) =>
                {
                    if launch
                        .child
                        .as_mut()
                        .expect("helper child is present")
                        .try_wait()
                        .ok()
                        .flatten()
                        .is_some()
                        || Instant::now() >= deadline
                    {
                        return Err(io_error("framework helper did not accept"));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return Err(io_error("framework helper connection failed")),
            }
        };
        let uid =
            peer_uid(&stream).map_err(|_| io_error("cannot authenticate framework helper"))?;
        stream
            .set_read_timeout(Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))
            .map_err(|_| io_error("cannot bound framework helper hello"))?;
        let hello: HelperHello = receive_json(&mut stream)?;
        registry.accept_hello(uid, hello)?;
        let connection = Arc::new(HelperConnection::new(stream, recycle)?);
        let (child, socket_path) = launch.finish();
        Ok(Self {
            child,
            connection,
            jar,
            socket_path,
        })
    }

    fn is_alive(&mut self) -> bool {
        !self.connection.is_broken() && self.child.try_wait().is_ok_and(|status| status.is_none())
    }
}

pub(crate) struct FrameworkProvider {
    module_root: PathBuf,
    sdk_int: u32,
    recycle: Arc<Recycle>,
    state: StdMutex<FrameworkSlot>,
}

struct FrameworkSlot {
    permitted: bool,
    generation: SourceGeneration,
    active: Option<ActiveFramework>,
}

struct ActiveFramework {
    helper: FrameworkHelper,
    uses: FrameworkUses,
    probes: [bool; 3],
}

#[derive(Default)]
struct FrameworkUses {
    in_flight: usize,
    last_completed: Option<Instant>,
}

impl FrameworkUses {
    fn begin(&mut self) {
        self.in_flight += 1;
        self.last_completed = None;
    }

    fn finish(&mut self, now: Instant) {
        self.in_flight -= 1;
        if self.in_flight == 0 {
            self.last_completed = Some(now);
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.last_completed
            .map(|completed| completed + HELPER_IDLE_PERIOD)
    }
}

pub(crate) struct FrameworkUse {
    provider: Arc<FrameworkProvider>,
    generation: u64,
    pub(crate) connection: Arc<HelperConnection>,
    pub(crate) jar: PathBuf,
}

impl FrameworkProvider {
    fn state(&self) -> std::sync::MutexGuard<'_, FrameworkSlot> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn acquire(
        self: &Arc<Self>,
        family: Option<HelperFamily>,
    ) -> Result<FrameworkUse, DomainError> {
        let usage = {
            let mut state = self.state();
            if !state.permitted {
                return Err(DomainError::new(
                    ErrorCode::CapabilityUnavailable,
                    "framework provider is unavailable",
                ));
            }
            if state
                .active
                .as_mut()
                .is_some_and(|active| !active.helper.is_alive())
            {
                state.active = None;
            }
            if state.active.is_none() {
                if !framework_boot_completed() {
                    return Err(DomainError::new(
                        ErrorCode::CapabilityUnavailable,
                        "Android framework has not completed boot",
                    ));
                }
                let generation = state.generation.advance()?;
                let helper = FrameworkHelper::start(
                    &self.module_root,
                    self.sdk_int,
                    generation,
                    Arc::clone(&self.recycle),
                )?;
                state.active = Some(ActiveFramework {
                    helper,
                    uses: FrameworkUses::default(),
                    probes: [false; 3],
                });
            }
            let generation = state.generation.current();
            let active = state.active.as_mut().expect("framework helper started");
            active.uses.begin();
            FrameworkUse {
                provider: Arc::clone(self),
                generation,
                connection: Arc::clone(&active.helper.connection),
                jar: active.helper.jar.clone(),
            }
        };
        if let Some(family) = family {
            usage.probe(family)?;
        }
        Ok(usage)
    }

    fn idle_deadline(&self) -> Option<Instant> {
        self.state().active.as_ref()?.uses.deadline()
    }

    fn maintain(&self, permitted: bool) {
        let mut state = self.state();
        state.permitted = permitted;
        if state.active.as_mut().is_some_and(|active| {
            (!permitted && active.uses.in_flight == 0)
                || !active.helper.is_alive()
                || active
                    .uses
                    .deadline()
                    .is_some_and(|deadline| deadline <= Instant::now())
        }) {
            state.active = None;
        }
    }

    fn stop(&self) {
        let mut state = self.state();
        state.permitted = false;
        state.active = None;
    }
}

impl FrameworkUse {
    fn probe(&self, family: HelperFamily) -> Result<(), DomainError> {
        {
            let mut state = self.provider.state();
            let active = Self::active(&mut state, self.generation).ok_or_else(|| {
                DomainError::new(
                    ErrorCode::StaleAuthority,
                    "framework helper generation has ended",
                )
            })?;
            if active.probes[family.index()] {
                return Ok(());
            }
        }
        match family {
            HelperFamily::Launch => self
                .connection
                .request(&serde_json::json!({"operation": "probe_launch"}))?,
            HelperFamily::Notifications => self
                .connection
                .request(&serde_json::json!({"operation": "probe_notifications"}))?,
            HelperFamily::Clipboard => {
                run_clipboard_child(&self.jar, "probe", &serde_json::json!({}), None)?
            }
        };
        let mut state = self.provider.state();
        if let Some(active) = Self::active(&mut state, self.generation) {
            active.probes[family.index()] = true;
        }
        Ok(())
    }

    fn active(state: &mut FrameworkSlot, generation: u64) -> Option<&mut ActiveFramework> {
        (state.generation.current() == generation).then_some(())?;
        state.active.as_mut()
    }

    pub(crate) fn denied(&self, family: HelperFamily) {
        if let Some(active) = Self::active(&mut self.provider.state(), self.generation) {
            active.probes[family.index()] = false;
        }
    }
}

impl Drop for FrameworkUse {
    fn drop(&mut self) {
        if let Some(active) = Self::active(&mut self.provider.state(), self.generation) {
            active.uses.finish(Instant::now());
        }
        self.provider.recycle.changed();
    }
}

impl Drop for FrameworkHelper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.socket_path);
    }
}

pub(crate) fn new_uuid() -> Result<UuidV4, DomainError> {
    UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "UUID generation failed"))
}

const fn io_error(reason: &'static str) -> DomainError {
    DomainError::new(ErrorCode::IoError, reason)
}

#[cfg(test)]
mod framework_lifecycle_tests {
    use super::*;

    #[test]
    fn idle_period_starts_after_the_last_concurrent_use_finishes() {
        let mut uses = FrameworkUses::default();
        let start = Instant::now();
        uses.begin();
        uses.begin();
        uses.finish(start + Duration::from_secs(29));
        assert_eq!(uses.deadline(), None);
        uses.finish(start + Duration::from_secs(35));
        assert_eq!(uses.deadline(), Some(start + Duration::from_secs(65)));
        uses.begin();
        assert_eq!(uses.deadline(), None);
    }
}
