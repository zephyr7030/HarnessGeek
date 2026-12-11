use crate::{
    ModuleIdentity, ModuleObservation, framework_jar,
    host::recycle::Recycle,
    platform::{
        helper::FrameworkProvider,
        supervisor::{AlarmDelivery, SupervisorAlarmWake},
    },
};
use common::SUPERVISOR_ALARM_ENV;
use crate::id::UuidV4;
use crate::tools::context_types::ContextStatus;
use crate::error::ErrorCode;
use crate::error::ToolError;
use std::{
    fs,
    path::Path,
    sync::{Arc, atomic::{AtomicI64, Ordering}},
    time::{Duration, Instant},
};

pub(crate) use crate::VERSION_CODE;

pub(crate) struct MagiskHost {
    tools: Arc<crate::tools::Tools>,
    instance_id: UuidV4,
    helper: Arc<FrameworkProvider>,
    framework_configured: bool,
    module_ready: bool,
    wake_alarm_ready: bool,
    next_due: Arc<AtomicI64>,
    async_runtime: tokio::runtime::Runtime,
}

pub(crate) struct HostServices {
    pub recycle: Arc<Recycle>,
    pub alarm: Arc<AlarmDelivery>,
    pub agent: std::sync::Weak<crate::agent::host::AgentHost>,
}

impl MagiskHost {
    pub(crate) fn activate(
        module_root: &Path,
        canonical_base: &Path,
        sdk_int: u32,
        services: HostServices,
    ) -> Result<Self, ToolError> {
        let instance_id = new_uuid()?;
        let wake_alarm_ready =
            std::env::var_os(SUPERVISOR_ALARM_ENV).is_some_and(|value| value == "1");
        let framework_configured = framework_jar(module_root, sdk_int).is_file();
        let helper = Arc::new(FrameworkProvider::new(module_root, sdk_int, framework_configured, {
            let recycle = Arc::clone(&services.recycle);
            Arc::new(move || recycle.changed())
        }));
        let async_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "Runtime executor failed"))?;
        let next_due = Arc::new(AtomicI64::new(0));
        let tools = Arc::new(crate::tools::Tools::new(
            canonical_base.to_path_buf(),
            Arc::clone(&helper),
            framework_jar(module_root, sdk_int),
            sdk_int,
            {
                let recycle = Arc::clone(&services.recycle);
                Box::new(move || recycle.changed())
            },
            start_agent(services.agent),
            async_runtime.handle().clone(),
        )?);
        // Startup work is admitted before the daemon releases the supervisor's wake source.
        let mut scheduler = crate::tools::automation::Scheduler::new(
            Arc::clone(&tools),
            wake_alarm_ready.then(|| {
                SupervisorAlarmWake::new(Arc::clone(&services.alarm), Arc::clone(&next_due))
            }),
            Arc::clone(&helper),
        );
        scheduler.pass();
        tools.automations.publish_ready(&tools);
        async_runtime.spawn(scheduler.run());
        Ok(Self {
            tools,
            instance_id,
            helper,
            framework_configured,
            module_ready: true,
            wake_alarm_ready,
            next_due,
            async_runtime,
        })
    }

    pub(crate) fn instance_id(&self) -> &UuidV4 {
        &self.instance_id
    }

    pub(crate) fn tools(&self) -> &Arc<crate::tools::Tools> {
        &self.tools
    }

    pub(crate) fn status(&self) -> ContextStatus {
        self.tools.status()
    }

    pub(crate) fn activity(&self) -> Vec<&'static str> {
        self.tools.activity()
    }

    pub(crate) fn close_if_idle(&self, confirm: impl FnOnce() -> bool) -> Option<bool> {
        self.tools.close_if_idle(confirm)
    }

    pub(crate) fn wake_alarm_ready(&self) -> bool {
        self.wake_alarm_ready
    }

    pub(crate) fn next_due(&self) -> Option<i64> {
        let timestamp = self.next_due.load(Ordering::Acquire);
        (timestamp > 0).then_some(timestamp)
    }

    /// Whether the module is still installed and enabled; root work stops when it is not.
    pub(crate) fn module_ready(&self) -> bool {
        self.module_ready
    }

    pub(crate) fn helper_ready(&self) -> bool {
        self.helper.active()
    }

    pub(crate) fn shutdown(self) {
        self.helper.stop();
        self.async_runtime.shutdown_timeout(Duration::from_secs(5));
    }

    pub(crate) fn next_fact_retry(&self) -> Option<Instant> {
        self.helper.idle_deadline()
    }

    pub(crate) fn refresh_runtime_facts(&mut self, module_ready: bool) {
        self.module_ready = module_ready;
        self.helper
            .maintain(self.framework_configured && module_ready);
    }
}

pub(crate) fn observe_module(
    module_root: &Path,
    identity: &ModuleIdentity,
) -> Result<ModuleObservation, ToolError> {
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

fn parse_module_property(path: &Path, identity: &ModuleIdentity) -> Result<u64, ToolError> {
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
        return Err(ToolError::new(
            ErrorCode::ProtocolIncompatible,
            "module id does not match daemon build",
        ));
    }
    version_code.ok_or_else(|| {
        ToolError::new(ErrorCode::ProtocolIncompatible, "module version is missing")
    })
}

/// Starts an automation's agent step on the agent host.
fn start_agent(agent: std::sync::Weak<crate::agent::host::AgentHost>) -> Box<crate::tools::StartAgent> {
    Box::new(move |name, prompt| {
        agent
            .upgrade()
            .ok_or_else(|| {
                ToolError::new(
                    ErrorCode::CapabilityUnavailable,
                    "the agent host is unavailable",
                )
            })?
            .start_automation(name, prompt)
            .map(|_| ())
    })
}

pub(crate) fn new_uuid() -> Result<UuidV4, ToolError> {
    UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
        .map_err(|_| ToolError::new(ErrorCode::InternalError, "UUID generation failed"))
}

const fn io_error(reason: &'static str) -> ToolError {
    ToolError::new(ErrorCode::IoError, reason)
}
