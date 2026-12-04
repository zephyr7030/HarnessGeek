use crate::DomainError;
use contract::{
    Availability, CapabilityState, EffectiveCapabilities, GrantFacts, RuntimeHost, RuntimeReadiness,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CapabilityContext {
    pub sdk_int: u32,
    pub host: RuntimeHost,
    pub readiness: RuntimeReadiness,
}

pub fn any_sufficient(states: &[CapabilityState]) -> CapabilityState {
    if states.contains(&CapabilityState::Available) {
        CapabilityState::Available
    } else if states
        .iter()
        .all(|state| *state == CapabilityState::Unavailable)
    {
        CapabilityState::Unavailable
    } else {
        CapabilityState::Unknown
    }
}

pub fn all_required(states: &[CapabilityState]) -> CapabilityState {
    if states.contains(&CapabilityState::Unavailable) {
        CapabilityState::Unavailable
    } else if states
        .iter()
        .all(|state| *state == CapabilityState::Available)
    {
        CapabilityState::Available
    } else {
        CapabilityState::Unknown
    }
}

fn base(readiness: RuntimeReadiness) -> CapabilityState {
    match readiness {
        RuntimeReadiness::Ready => CapabilityState::Available,
        RuntimeReadiness::Unavailable => CapabilityState::Unavailable,
        RuntimeReadiness::Initializing => CapabilityState::Unknown,
    }
}

fn output(state: CapabilityState) -> Availability {
    Availability {
        state,
        reason: None,
    }
}

pub fn derive_capabilities(
    grants: &GrantFacts,
    context: CapabilityContext,
) -> Result<EffectiveCapabilities, DomainError> {
    if !(33..=37).contains(&context.sdk_int) {
        return Err(DomainError::invalid(
            "sdk_int is outside the supported range",
        ));
    }
    let runtime = base(context.readiness);
    let gated = |state| output(all_required(&[runtime, state]));
    let any = |states: &[CapabilityState]| any_sufficient(states);
    let RuntimeHost::MagiskBackend = context.host;
    let command_root = all_required(&[grants.magisk_root.state, grants.execution_root_guard.state]);
    let network_local = if context.sdk_int <= 36 {
        CapabilityState::Available
    } else {
        any(&[grants.magisk_root.state, grants.android_local_network.state])
    };
    let root = grants.magisk_root.state;
    Ok(EffectiveCapabilities {
        filesystem_privileged_path: gated(root),
        command_app: gated(CapabilityState::Unavailable),
        command_shell: gated(CapabilityState::Unavailable),
        command_root: gated(command_root),
        network_inspect: output(runtime),
        network_internet: output(runtime),
        network_local: gated(network_local),
        network_capture: gated(root),
        network_inject: gated(root),
        visual_image: gated(root),
        visual_hierarchy: gated(root),
        visual_coordinate_input: gated(root),
        visual_key_input: gated(root),
        visual_text_input: gated(root),
        automation_persistent_time: gated(grants.magisk_wake_alarm.state),
        android_notification_access: gated(grants.magisk_notifications.state),
    })
}
