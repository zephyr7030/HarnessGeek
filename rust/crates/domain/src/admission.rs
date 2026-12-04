use crate::DomainError;
use contract::{
    CapabilityState, ErrorCode, ExecutionClass, FileTargetType, RunAs, RuntimeHost, UuidV4,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    MagiskNative,
    MagiskFramework,
}

impl Provider {
    pub const fn execution_class(self) -> ExecutionClass {
        match self {
            Self::MagiskNative => ExecutionClass::Magisk,
            Self::MagiskFramework => ExecutionClass::AndroidFramework,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmissionFence {
    pub runtime_epoch: UuidV4,
    pub host_generation: u64,
    pub runtime_instance_id: UuidV4,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedExecutor {
    host: RuntimeHost,
    provider: Provider,
    execution_class: ExecutionClass,
    capability_generation: u64,
    fence: AdmissionFence,
}

impl AdmittedExecutor {
    pub const fn host(&self) -> RuntimeHost {
        self.host
    }

    pub const fn provider(&self) -> Provider {
        self.provider
    }

    pub const fn execution_class(&self) -> ExecutionClass {
        self.execution_class
    }

    pub const fn capability_generation(&self) -> u64 {
        self.capability_generation
    }

    pub const fn fence(&self) -> &AdmissionFence {
        &self.fence
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolverFacts {
    pub magisk_native: CapabilityState,
    pub magisk_framework: CapabilityState,
    pub magisk_launch: CapabilityState,
    pub magisk_clipboard: CapabilityState,
    pub magisk_notifications: CapabilityState,
    pub generations: ProviderGenerations,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProviderGenerations {
    pub magisk_native: u64,
    pub magisk_framework: u64,
}

impl ProviderGenerations {
    const fn for_provider(self, provider: Provider) -> u64 {
        match provider {
            Provider::MagiskNative => self.magisk_native,
            Provider::MagiskFramework => self.magisk_framework,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkRoute {
    InspectOrDiagnose,
    Capture,
    Inject,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilesystemRoute {
    InspectOrRead,
    Mutation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisualRoute {
    Display,
    Transform,
    Hierarchy,
    Image,
    CoordinateInput,
    KeyInput,
    FocusedText,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AndroidRoute {
    PackageInspect,
    PackageList,
    PackageForceStop,
    LaunchOrIntent,
    Clipboard,
    Notification,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutorRequest {
    Command(RunAs),
    Filesystem {
        route: FilesystemRoute,
        target_type: FileTargetType,
    },
    Network(NetworkRoute),
    Visual(VisualRoute),
    Android(AndroidRoute),
}

fn available(state: CapabilityState) -> bool {
    state == CapabilityState::Available
}

fn choose(
    host: RuntimeHost,
    fence: AdmissionFence,
    candidates: &[(CapabilityState, Provider)],
    generations: ProviderGenerations,
) -> Result<AdmittedExecutor, DomainError> {
    let provider = candidates
        .iter()
        .find_map(|(state, provider)| available(*state).then_some(*provider))
        .ok_or_else(|| {
            DomainError::new(
                ErrorCode::CapabilityUnavailable,
                "no authoritative provider is available",
            )
        })?;
    Ok(AdmittedExecutor {
        host,
        provider,
        execution_class: provider.execution_class(),
        capability_generation: generations.for_provider(provider),
        fence,
    })
}

pub fn resolve_executor(
    host: RuntimeHost,
    fence: AdmissionFence,
    facts: ResolverFacts,
    request: ExecutorRequest,
) -> Result<AdmittedExecutor, DomainError> {
    let RuntimeHost::MagiskBackend = host;
    let candidates: Vec<(CapabilityState, Provider)> = match request {
        ExecutorRequest::Command(RunAs::Root) => {
            vec![(facts.magisk_native, Provider::MagiskNative)]
        }
        // The root edition has no App process to run as, and no Shizuku.
        ExecutorRequest::Command(RunAs::App | RunAs::Shell) => {
            return Err(DomainError::new(
                ErrorCode::RunAsUnavailable,
                "only the root identity is available on the root host",
            ));
        }
        ExecutorRequest::Filesystem {
            target_type: FileTargetType::Path,
            ..
        } => vec![(facts.magisk_native, Provider::MagiskNative)],
        ExecutorRequest::Filesystem {
            route: FilesystemRoute::Mutation,
            target_type: FileTargetType::ContentUri,
        } => {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "content URI mutation is unsupported in protocol v1",
            ));
        }
        // The root host reaches content providers through the platform `content` command it
        // runs under its own root guard.
        ExecutorRequest::Filesystem {
            route: FilesystemRoute::InspectOrRead,
            target_type: FileTargetType::ContentUri,
        } => vec![(facts.magisk_native, Provider::MagiskNative)],
        ExecutorRequest::Network(_) | ExecutorRequest::Visual(_) => {
            vec![(facts.magisk_native, Provider::MagiskNative)]
        }
        ExecutorRequest::Android(
            AndroidRoute::PackageInspect
            | AndroidRoute::PackageList
            | AndroidRoute::PackageForceStop,
        ) => vec![(facts.magisk_native, Provider::MagiskNative)],
        ExecutorRequest::Android(AndroidRoute::LaunchOrIntent) => {
            vec![(facts.magisk_launch, Provider::MagiskFramework)]
        }
        ExecutorRequest::Android(AndroidRoute::Clipboard) => {
            vec![(facts.magisk_clipboard, Provider::MagiskFramework)]
        }
        ExecutorRequest::Android(AndroidRoute::Notification) => {
            vec![(facts.magisk_notifications, Provider::MagiskFramework)]
        }
    };
    choose(host, fence, &candidates, facts.generations)
}
