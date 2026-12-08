use crate::{
    HelperFamily, HelperHello, HelperRegistry, ModuleIdentity, ModuleObservation, SourceGeneration,
    android::{HelperConnection, HelperPort, MagiskAndroidPort, run_clipboard_child},
    automation_wake::{AlarmDelivery, SupervisorAlarmWake},
    command::{CommandQuarantine, MagiskCommandProcessPort, RootCommandGuard},
    content::RootContentPort,
    helper_family_facts,
    magisk_guard_recovery::{
        FilesystemMagiskGuardRecovery, ProcFacts, execute_guard_recovery, probe_root_guard,
        read_boot_id, read_start_ticks,
    },
    network::{
        MagiskCaptureBackend, MagiskNetworkSource, NativeNetworkDefaultEventSource,
        NativeNetworkPort,
    },
    recycle::{CleanupWatch, Recycle},
    unix_transport::{peer_uid, receive_json},
    visual::MagiskVisualPort,
};
use chrono::{SecondsFormat, Utc};
use common::SUPERVISOR_ALARM_ENV;
use contract::{
    Availability, CapabilityState, ContextCall, ErrorCode, PublicPayload, RunAs, UuidV4,
};
use domain::DomainError;
use persistence::{
    JsonPersistencePort, LifetimeLease, RuntimeArtifactPort, RuntimeLive, RuntimeOwner, StateStore,
    await_guard_recovery_plan,
};
use runtime::{
    CapabilityPort, CompositeExecutionSurface, HostControlPort, NativeAndroidExecutionSurface,
    NativeCommandExecutionSurface, NativeFilesystemExecutionSurface, NativeNetworkExecutionSurface,
    NativeVisualExecutionSurface, ProviderToken, RecoveryProof, RuntimeCapabilityPort, RuntimeCore,
    RuntimeVertical, VerticalEnvironment,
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
        atomic::{AtomicBool, AtomicI64, Ordering},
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
    vertical: RuntimeVertical,
    helper: Arc<FrameworkProvider>,
    framework_configured: bool,
    guard_ready: bool,
    module_ready: bool,
    wake_alarm_ready: bool,
    capability_generation: SourceGeneration,
    command_quarantine: Arc<CommandQuarantine>,
    cleanup_watch: CleanupWatch,
    /// The fault that ended this instance's resident Automation scheduler, published as explicit
    /// capability loss by the next runtime fact refresh.
    automation_fault: Arc<StdMutex<Option<DomainError>>>,
    next_due: Arc<AtomicI64>,
    async_runtime: tokio::runtime::Runtime,
}

/// The one path from a public request to this host's Core.
#[derive(Clone)]
pub(crate) struct HostSubmitter {
    core: MagiskCore,
    vertical: RuntimeVertical,
    admission_open: Arc<AtomicBool>,
    store: Arc<StateStore>,
    lease: Arc<LifetimeLease>,
    handle: tokio::runtime::Handle,
    tools: Arc<crate::tools::Tools>,
}

impl HostSubmitter {
    async fn submit(&self, encoded: Vec<u8>) -> Result<Vec<u8>, DomainError> {
        self.store.validate_lease(&self.lease)?;
        let now = Utc::now();
        let now_ms = u64::try_from(now.timestamp_millis())
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "system time is invalid"))?;
        let admission_open = self.admission_open.load(Ordering::SeqCst);
        if let Ok((request, operation)) = runtime::decode_public(&encoded) {
            let tools = Arc::clone(&self.tools);
            let response = tokio::task::spawn_blocking(move || {
                tools.call(request.request_id.clone(), &operation, &request.payload)
            })
            .await
            .map_err(|_| {
                DomainError::new(ErrorCode::InternalError, "a tool call ended unexpectedly")
            })?;
            if let Some(response) = response {
                return serde_json::to_vec(&response).map_err(|_| {
                    DomainError::new(ErrorCode::InternalError, "tool response encoding failed")
                });
            }
        }
        let vertical = &self.vertical;
        Ok(runtime::submit_public(
            &self.core,
            &encoded,
            now.to_rfc3339_opts(SecondsFormat::Millis, true),
            now_ms,
            admission_open,
            |request| {
                std::future::ready(
                    if admission_open
                        || matches!(
                            &request.payload,
                            PublicPayload::Context {
                                call: ContextCall::Status(_)
                            }
                        )
                    {
                        vertical.dispatch_installed(request)
                    } else {
                        Err(DomainError::new(
                            ErrorCode::HostTransitionPending,
                            "Runtime maintenance is in progress",
                        ))
                    },
                )
            },
        )
        .await)
    }

    pub(crate) async fn acquire_screen(
        &self,
    ) -> Result<Option<runtime::ScreenPermit>, DomainError> {
        self.core.acquire_screen().await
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

type MagiskCore = RuntimeCore<
    JsonPersistencePort,
    RuntimeArtifactPort,
    MagiskExecutionSurface,
    RuntimeCapabilityPort,
    MagiskHostControl,
>;

type MagiskFilesystemSurface =
    NativeFilesystemExecutionSurface<RuntimeCapabilityPort, RootContentPort>;

/// The root edition runs commands as root only.
const COMMAND_IDENTITIES: &[RunAs] = &[RunAs::Root];
const HELPER_IDLE_PERIOD: Duration = Duration::from_secs(30);

/// The Magisk host's own capture backend and observation source, so this host owns every
/// `network.inspect` field family and the raw capture/injection primitive (S-NET-001, S-NET-005).
type MagiskNetworkPort = NativeNetworkPort<MagiskNetworkSource, MagiskCaptureBackend>;

type MagiskNetworkSurface = NativeNetworkExecutionSurface<RuntimeCapabilityPort, MagiskNetworkPort>;

type MagiskVisualSurface = NativeVisualExecutionSurface<
    RuntimeArtifactPort,
    RuntimeCapabilityPort,
    MagiskVisualPort<RuntimeCapabilityPort>,
>;

type MagiskAndroidSurface = NativeAndroidExecutionSurface<RuntimeCapabilityPort, MagiskAndroidPort>;

type MagiskExecutionSurface = CompositeExecutionSurface<
    MagiskFilesystemSurface,
    NativeCommandExecutionSurface<RuntimeCapabilityPort, MagiskCommandProcessPort>,
    MagiskNetworkSurface,
    MagiskVisualSurface,
    MagiskAndroidSurface,
>;

pub(crate) struct HostServices {
    pub recycle: Arc<crate::recycle::Recycle>,
    pub alarm: Arc<AlarmDelivery>,
    pub agent: std::sync::Weak<agent::host::AgentHost>,
}

impl MagiskHost {
    pub(crate) fn activate(
        store: Arc<StateStore>,
        identity: &ModuleIdentity,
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
        let model = fixed_property("ro.product.model")?;
        let environment = VerticalEnvironment {
            sdk_int,
            abi: fixed_property("ro.product.cpu.abi")?,
            timezone: fixed_property("persist.sys.timezone")?,
            name: model.clone(),
            manufacturer: fixed_property("ro.product.manufacturer")?,
            model,
            device: fixed_property("ro.product.device")?,
            build_fingerprint: fixed_property("ro.build.fingerprint")?,
            version_name: env!("CARGO_PKG_VERSION").to_owned(),
            version_code: VERSION_CODE,
            runtime_epoch: owner.runtime_epoch.clone(),
            host_generation: owner.host_generation,
        };
        let vertical = RuntimeVertical::new(environment)?;
        let mut guard_ready = recovery.guards_are_clean()
            && probe_root_guard(
                canonical_base,
                &module_root.join("bin/harnessgeek-exec-guard"),
                lease.live(),
            )
            .unwrap_or(false);
        let mut capability_generation = SourceGeneration::initial();
        let wake_alarm_ready =
            std::env::var_os(SUPERVISOR_ALARM_ENV).is_some_and(|value| value == "1");
        register(
            &vertical,
            "magisk.module",
            CapabilityState::Available,
            None,
            false,
            capability_generation.current(),
        )?;
        register(
            &vertical,
            "magisk.root",
            capability_state(guard_ready),
            (!guard_ready).then_some("CLEANUP_UNVERIFIED"),
            guard_ready,
            capability_generation.current(),
        )?;
        register(
            &vertical,
            "execution.root_guard",
            capability_state(guard_ready),
            (!guard_ready).then_some("CLEANUP_UNVERIFIED"),
            guard_ready,
            capability_generation.current(),
        )?;
        register(
            &vertical,
            "magisk.wake_alarm",
            capability_state(wake_alarm_ready),
            (!wake_alarm_ready).then_some("WAKE_ALARM_UNAVAILABLE"),
            wake_alarm_ready,
            capability_generation.current(),
        )?;
        let framework_configured = crate::framework_jar(module_root, sdk_int).is_file();
        let helper = Arc::new(FrameworkProvider {
            module_root: module_root.to_path_buf(),
            sdk_int,
            recycle: Arc::clone(&services.recycle),
            vertical: vertical.clone(),
            state: StdMutex::new(FrameworkSlot {
                permitted: framework_configured && guard_ready,
                generation: SourceGeneration::initial(),
                active: None,
            }),
        });
        let helper_port = HelperPort::new(Arc::clone(&helper));
        register(
            &vertical,
            "magisk.framework",
            capability_state(framework_configured),
            (!framework_configured).then_some("HELPER_UNAVAILABLE"),
            framework_configured,
            capability_generation.current(),
        )?;
        for fact in helper_family_facts(framework_configured, |_| true) {
            register(
                &vertical,
                fact.family.key(),
                fact.state,
                fact.reason,
                fact.state == CapabilityState::Available,
                capability_generation.current(),
            )?;
        }
        if !guard_ready {
            vertical.set_unavailable("CLEANUP_UNVERIFIED")?;
        }
        let capabilities = vertical.capability_port(instance_id.clone());
        let cleanup_watch = CleanupWatch::new(
            Arc::clone(&store),
            Arc::clone(&lease),
            canonical_base.to_path_buf(),
            boot_id.clone(),
            capabilities.clone(),
            Arc::clone(&services.recycle),
        );
        // Guards this start found unsettled may still write their verdicts.
        if !recovery.guards_are_clean() {
            cleanup_watch.start()?;
        }
        // A start that fails past here must not leave the watch holding this instance's lease.
        let stop_watch = crate::recycle::StopWatchOnFailure::new(cleanup_watch.clone());
        let command_output = Arc::new(crate::command::CommandOutputs::default());
        let agent = services.agent.clone();
        let host_control = MagiskHostControl {
            agent: services.agent,
            recycle: Arc::clone(&services.recycle),
            command_output: Arc::clone(&command_output),
            store: Arc::clone(&store),
            lease: Arc::clone(&lease),
            cleanup_watch: cleanup_watch.clone(),
            capabilities: capabilities.clone(),
            recovery_proof: if recovery.guards_are_clean() {
                RecoveryProof::Clean
            } else {
                RecoveryProof::CleanupUnverified
            },
        };
        host_control.prepare()?;
        host_control.activate(&capabilities.current()?.fence)?;
        let artifacts = RuntimeArtifactPort::new(Arc::clone(&store), Arc::clone(&lease));
        let outputs = runtime::OutputFiles::new(canonical_base);
        let command_quarantine = Arc::new(CommandQuarantine::default());
        let command_root = Arc::new(RootCommandGuard::new(
            canonical_base.to_path_buf(),
            crate::command::guard_path(module_root),
            owner.runtime_epoch.clone(),
            instance_id.clone(),
            boot_id.clone(),
            Arc::clone(&command_quarantine),
            command_output,
        ));
        let content = RootContentPort::new(canonical_base.to_path_buf());
        let visual = NativeVisualExecutionSurface::new(artifacts.clone(), capabilities.clone())
            .with_primitives(MagiskVisualPort::new(
                canonical_base.to_path_buf(),
                capabilities.clone(),
                command_root.clone(),
                content.clone(),
                helper_port.clone(),
                crate::framework_jar(module_root, sdk_int),
            ));
        let screen_queue = visual.screen_queue();
        let executions = CompositeExecutionSurface::new(
            NativeFilesystemExecutionSurface::new(
                canonical_base.to_path_buf(),
                capabilities.clone(),
                ProviderToken::MagiskNative,
            )
            .with_framework(content.clone()),
        )
        .with_command(NativeCommandExecutionSurface::new(
            outputs.clone(),
            capabilities.clone(),
            COMMAND_IDENTITIES,
            MagiskCommandProcessPort::new(command_root.clone()),
        ))
        .with_network(NativeNetworkExecutionSurface::new(
            outputs.clone(),
            capabilities.clone(),
            NativeNetworkPort::new(
                MagiskNetworkSource::new(helper_port.clone()),
                MagiskCaptureBackend,
                outputs,
            ),
        ))
        .with_android(
            NativeAndroidExecutionSurface::new(capabilities.clone(), identity.frontend_package)
                .with_primitives(MagiskAndroidPort::new(
                    command_root.clone(),
                    helper_port.clone(),
                )),
        )
        .with_visual(visual);
        let core = RuntimeCore::new(
            JsonPersistencePort::new(Arc::clone(&store), Arc::clone(&lease)),
            artifacts.clone(),
            executions,
            capabilities,
            host_control,
        )
        .with_screen_queue(screen_queue.clone())
        .with_network_default_event_source(Arc::new(NativeNetworkDefaultEventSource::new(
            helper_port,
        )));
        let async_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "Runtime executor failed"))?;
        let now = Utc::now();
        let terminal_at_ms = u64::try_from(now.timestamp_millis())
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "system time is invalid"))?;
        if !recovery.prior_instances().is_empty() {
            let ended_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
            for old_instance_id in recovery.prior_instances() {
                async_runtime.block_on(core.recover_old_instance(
                    old_instance_id,
                    ended_at.clone(),
                    terminal_at_ms,
                ))?;
            }
        }
        async_runtime.block_on(core.prune_history_at(terminal_at_ms))?;
        let mut mechanics = FilesystemMagiskGuardRecovery::new(canonical_base, &store, &lease);
        if execute_guard_recovery(&recovery, &mut mechanics).is_err() {
            guard_ready = false;
            let generation = capability_generation.advance()?;
            register(
                &vertical,
                "magisk.root",
                CapabilityState::Unavailable,
                Some("CLEANUP_UNVERIFIED"),
                false,
                generation,
            )?;
            register(
                &vertical,
                "execution.root_guard",
                CapabilityState::Unavailable,
                Some("CLEANUP_UNVERIFIED"),
                false,
                generation,
            )?;
            vertical.set_unavailable("CLEANUP_UNVERIFIED")?;
        }
        let automation_fault = Arc::new(StdMutex::new(None));
        async_runtime.block_on(core.initialize_activity_reasons())?;
        let next_due = Arc::new(AtomicI64::new(0));
        let tools = Arc::new(crate::tools::Tools::new(
            canonical_base.to_path_buf(),
            HelperPort::new(Arc::clone(&helper)),
            crate::framework_jar(module_root, sdk_int),
            identity.frontend_package,
            {
                let recycle = Arc::clone(&services.recycle);
                Box::new(move || recycle.changed())
            },
            automation_hooks(agent, screen_queue, async_runtime.handle().clone()),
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
            core,
            vertical: vertical.clone(),
            admission_open: Arc::new(AtomicBool::new(true)),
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
            vertical,
            helper,
            framework_configured,
            guard_ready,
            module_ready: true,
            wake_alarm_ready,
            capability_generation,
            command_quarantine,
            cleanup_watch,
            automation_fault,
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

    pub(crate) fn idle_activity(&self) -> Result<(Option<u64>, Vec<&'static str>), DomainError> {
        let (revision, mut reasons) = self
            .submitter
            .handle
            .block_on(self.submitter.core.idle_activity())?;
        for reason in self.submitter.tools.activity() {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
        Ok((revision.filter(|_| reasons.is_empty()), reasons))
    }

    pub(crate) fn lock_idle(
        &self,
        revision: u64,
    ) -> Result<Option<(tokio::sync::OwnedMutexGuard<()>, bool)>, DomainError> {
        let network = self.submitter.tools.automations.requires_network();
        Ok(self
            .submitter
            .handle
            .block_on(self.submitter.core.lock_idle(revision))?
            .map(|(guard, watch)| (guard, watch || network)))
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

    /// Closes public admission and records the reset intent under this instance's lease, once the
    /// store holds no live work. A refused reset reopens admission unchanged.
    pub(crate) fn record_reset_intent(
        &self,
        intent: &persistence::RuntimeResetIntent,
    ) -> Result<(), DomainError> {
        self.submitter.admission_open.store(false, Ordering::SeqCst);
        let recorded = self
            .store
            .record_reset_intent(&self.lease, intent, true, self.guard_ready);
        if recorded.is_err() {
            self.submitter.admission_open.store(true, Ordering::SeqCst);
        }
        recorded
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

    pub(crate) fn refresh_runtime_facts(
        &mut self,
        observed_module_ready: bool,
    ) -> Result<(), DomainError> {
        let scheduler_faulted = match self.automation_fault.lock() {
            Ok(fault) => fault.is_some(),
            Err(poisoned) => poisoned.into_inner().is_some(),
        };
        if scheduler_faulted && self.wake_alarm_ready {
            // Time-trigger admission stopped with the scheduler; persisted dues stay unchanged.
            self.wake_alarm_ready = false;
            let generation = self.capability_generation.advance()?;
            register(
                &self.vertical,
                "magisk.wake_alarm",
                CapabilityState::Unavailable,
                Some("WAKE_ALARM_UNAVAILABLE"),
                false,
                generation,
            )?;
        }
        if self.guard_ready && self.command_quarantine.is_flagged() {
            self.guard_ready = false;
            // A replacement already under way keeps reporting that it is recovering.
            if !self.cleanup_watch.active() {
                self.vertical.set_unavailable("CLEANUP_UNVERIFIED")?;
            }
            let generation = self.capability_generation.advance()?;
            for key in ["magisk.root", "execution.root_guard"] {
                register(
                    &self.vertical,
                    key,
                    CapabilityState::Unavailable,
                    Some("CLEANUP_UNVERIFIED"),
                    false,
                    generation,
                )?;
            }
        }
        if self.module_ready != observed_module_ready {
            self.module_ready = observed_module_ready;
            if !observed_module_ready {
                self.guard_ready = false;
                self.vertical.set_unavailable("MODULE_UNAVAILABLE")?;
            }
            let generation = self.capability_generation.advance()?;
            register(
                &self.vertical,
                "magisk.module",
                capability_state(observed_module_ready),
                (!observed_module_ready).then_some("MODULE_UNAVAILABLE"),
                false,
                generation,
            )?;
            for key in ["magisk.root", "execution.root_guard"] {
                register(
                    &self.vertical,
                    key,
                    capability_state(observed_module_ready && self.guard_ready),
                    (!(observed_module_ready && self.guard_ready))
                        .then_some("MODULE_OR_GUARD_UNAVAILABLE"),
                    observed_module_ready && self.guard_ready,
                    generation,
                )?;
            }
        }

        self.helper
            .maintain(self.framework_configured && self.module_ready && self.guard_ready);
        Ok(())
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

/// Names the device after its Settings name once the framework answers, which the helper's start
/// proves; until then, and when it has none, the model stands.
fn name_device(vertical: &RuntimeVertical) {
    if let Some(name) = device_name()
        && let Err(failed) = vertical.set_device_name(name)
    {
        eprintln!(
            "harnessgeekd: cannot set the device name: {:?}",
            failed.code
        );
    }
}

/// The name the owner gave this phone in Settings, bounded to the status contract's 256 bytes.
fn device_name() -> Option<String> {
    let output = Command::new("/system/bin/settings")
        .args(["get", "global", "device_name"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let mut name = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    if name.is_empty() || name == "null" {
        return None;
    }
    let mut end = name.len().min(256);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    Some(name)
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

/// What automation runs reach outside the tools: the agent host, and the screen queue the agent
/// shares with them.
fn automation_hooks(
    agent: std::sync::Weak<agent::host::AgentHost>,
    screen: runtime::ScreenQueue,
    handle: tokio::runtime::Handle,
) -> crate::tools::Hooks {
    crate::tools::Hooks {
        start_agent: Box::new(move |name, prompt| {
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
        }),
        acquire_screen: Box::new(move |limit, cancelled| {
            handle.block_on(async {
                let deadline = tokio::time::Instant::now() + limit;
                let acquire = screen.acquire();
                tokio::pin!(acquire);
                loop {
                    tokio::select! {
                        permit = &mut acquire => {
                            return permit.map(|permit| Box::new(permit) as Box<dyn Send>);
                        }
                        () = tokio::time::sleep(Duration::from_millis(100)) => {
                            if cancelled() {
                                return Err(DomainError::new(
                                    ErrorCode::Cancelled,
                                    "AutomationExecution was cancelled",
                                ));
                            }
                            if tokio::time::Instant::now() >= deadline {
                                return Err(DomainError::new(
                                    ErrorCode::Timeout,
                                    "automation timed out waiting for the screen",
                                ));
                            }
                        }
                    }
                }
            })
        }),
    }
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
    vertical: RuntimeVertical,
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
                name_device(&self.vertical);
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

impl Drop for FrameworkHelper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.socket_path);
    }
}

#[derive(Clone)]
struct MagiskHostControl {
    recycle: Arc<Recycle>,
    agent: std::sync::Weak<agent::host::AgentHost>,
    command_output: Arc<crate::command::CommandOutputs>,
    store: Arc<StateStore>,
    lease: Arc<LifetimeLease>,
    recovery_proof: RecoveryProof,
    cleanup_watch: CleanupWatch,
    capabilities: RuntimeCapabilityPort,
}

impl HostControlPort for MagiskHostControl {
    fn task_activity_changed(&self, _active_tasks: usize, _canonical_revision: u64) {
        self.recycle.changed();
    }

    fn running_command_output(
        &self,
        execution_id: &UuidV4,
    ) -> Option<contract::RunningCommandOutput> {
        self.command_output.get(execution_id)
    }

    fn start_automation_agent(&self, agent: &str, prompt: &str) -> Result<(), DomainError> {
        self.agent
            .upgrade()
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::CapabilityUnavailable,
                    "the agent host is unavailable",
                )
            })?
            .start_automation(agent, prompt)
            .map(|_| ())
    }

    fn cleanup_unverified(
        &self,
        fence: &domain::AdmissionFence,
        _execution_id: &UuidV4,
    ) -> Result<(), DomainError> {
        self.activate(fence)?;
        self.cleanup_watch.start()
    }

    fn prepare(&self) -> Result<(), DomainError> {
        self.store.validate_lease(&self.lease)
    }

    fn activate(&self, fence: &domain::AdmissionFence) -> Result<(), DomainError> {
        self.store.validate_lease(&self.lease)?;
        let live = self.lease.live();
        if live.runtime_epoch != fence.runtime_epoch
            || live.host_generation != fence.host_generation
            || live.runtime_instance_id != fence.runtime_instance_id
        {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "Magisk Runtime activation fence is stale",
            ));
        }
        Ok(())
    }

    fn recover(&self, _: &UuidV4) -> Result<RecoveryProof, DomainError> {
        self.store.validate_lease(&self.lease)?;
        if self.recovery_proof == RecoveryProof::CleanupUnverified {
            self.cleanup_watch.start()?;
        }
        Ok(self.recovery_proof)
    }

    fn store_write_failed(&self, error: &DomainError) {
        eprintln!(
            "harnessgeekd: canonical commit failed: {:?} {} errno={:?}",
            error.code, error.reason, error.os_error
        );
        if let Err(failed) = self.capabilities.withdraw_readiness_as("STORE_UNAVAILABLE") {
            eprintln!("harnessgeekd: cannot withdraw readiness: {:?}", failed.code);
        }
        if let Err(failed) = self.store.record_store_write_fault(&self.lease) {
            eprintln!(
                "harnessgeekd: cannot record the store fault: {:?}",
                failed.code
            );
        }
        self.recycle.changed();
    }

    fn store_write_recovered(&self) {
        eprintln!("harnessgeekd: canonical store takes writes again");
        if let Err(failed) = self
            .capabilities
            .restore_readiness_from("STORE_UNAVAILABLE")
        {
            eprintln!("harnessgeekd: cannot restore readiness: {:?}", failed.code);
        }
    }
}

fn register(
    vertical: &RuntimeVertical,
    key: &str,
    state: CapabilityState,
    reason: Option<&str>,
    has_executor: bool,
    source_generation: u64,
) -> Result<(), DomainError> {
    vertical.register_capability(
        key,
        Availability {
            state,
            reason: reason.map(str::to_owned),
        },
        source_generation,
        has_executor,
    )?;
    Ok(())
}

pub(crate) fn new_uuid() -> Result<UuidV4, DomainError> {
    UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "UUID generation failed"))
}

const fn capability_state(available: bool) -> CapabilityState {
    if available {
        CapabilityState::Available
    } else {
        CapabilityState::Unavailable
    }
}

const fn io_error(reason: &'static str) -> DomainError {
    DomainError::new(ErrorCode::IoError, reason)
}
