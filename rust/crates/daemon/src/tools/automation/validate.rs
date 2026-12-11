use crate::tools::error::ToolError;
use crate::tools::android_types::{AndroidClipboardInput, AndroidLaunchInput};
use crate::tools::automation_types::{Automation, AutomationAction, AutomationAndroidCall, AutomationCommandCall, AutomationCompatibleCall, AutomationElementInput, AutomationFilesystemCall, AutomationNetworkCall, AutomationTrigger, AutomationVisualCall, ConditionOperator, ElementOperation, ScalarValue};
use crate::tools::command_types::{CommandRunInput, RunAs};
use crate::tools::filesystem_types::{FileTarget, FilesystemDownloadInput, FilesystemManageInput};
use crate::tools::network_types::NetworkDiagnoseInput;
use crate::tools::visual_types::VisualInteractInput;
use std::collections::BTreeMap;

pub const MAX_AUTOMATION_DEPTH: u32 = 16;
pub const MAX_AUTOMATION_NODES: u32 = 512;
pub const MAX_EXPANDED_VISITS: u64 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AutomationMetrics {
    pub depth: u32,
    pub nodes: u32,
    pub expanded_visits: u64,
}

fn bounded(value: &str, min: usize, max: usize, reason: &'static str) -> Result<(), ToolError> {
    if value.len() < min || value.len() > max || value.contains('\0') {
        Err(ToolError::invalid(reason))
    } else {
        Ok(())
    }
}

fn scalar(value: &ScalarValue) -> Result<(), ToolError> {
    if let ScalarValue::String(value) = value {
        bounded(value, 0, 4096, "Automation scalar string is out of bounds")?;
    }
    Ok(())
}

fn state(state: &BTreeMap<String, ScalarValue>) -> Result<(), ToolError> {
    if state.len() > 64 {
        return Err(ToolError::new(
            crate::tools::error::ErrorCode::ResourceLimit,
            "Automation state contains more than 64 keys",
        ));
    }
    for (key, value) in state {
        bounded(key, 1, 64, "Automation state key is out of bounds")?;
        scalar(value)?;
    }
    Ok(())
}

fn target(target: &FileTarget) -> Result<(), ToolError> {
    bounded(&target.value, 1, 4096, "file target is out of bounds")
}

fn package(value: &str) -> Result<(), ToolError> {
    bounded(value, 1, 255, "package_name is out of bounds")
}

fn class(value: &str) -> Result<(), ToolError> {
    bounded(value, 1, 512, "class_name is out of bounds")
}

fn validate_manage(input: &FilesystemManageInput) -> Result<(), ToolError> {
    match input {
        FilesystemManageInput::Mkdir { target: value, .. }
        | FilesystemManageInput::Delete { target: value, .. } => target(value),
        FilesystemManageInput::Copy {
            source,
            destination,
            ..
        }
        | FilesystemManageInput::Move {
            source,
            destination,
            ..
        } => {
            target(source)?;
            target(destination)
        }
    }
}

fn validate_download(input: &FilesystemDownloadInput) -> Result<(), ToolError> {
    bounded(&input.url, 1, 4096, "download URL is out of bounds")?;
    target(&input.destination)?;
    if !(1000..=3_600_000).contains(&input.timeout_ms) {
        return Err(ToolError::invalid("download timeout is out of bounds"));
    }
    Ok(())
}

fn validate_command(input: &CommandRunInput) -> Result<(), ToolError> {
    bounded(&input.command, 1, 32_768, "command is out of bounds")?;
    if let Some(cwd) = &input.cwd {
        bounded(cwd, 1, 4096, "cwd is out of bounds")?;
        if !cwd.starts_with('/') {
            return Err(ToolError::invalid("cwd must be absolute"));
        }
    }
    if input
        .stdin
        .as_ref()
        .is_some_and(|value| value.len() > 65_536)
    {
        return Err(ToolError::invalid("stdin is out of bounds"));
    }
    let maximum_timeout = match input.run_as {
        RunAs::App | RunAs::Shell => 150_000,
        RunAs::Root => 3_600_000,
    };
    if !(1000..=maximum_timeout).contains(&input.timeout_ms) {
        return Err(ToolError::invalid("command timeout is out of bounds"));
    }
    if !(1024..=1_048_576).contains(&input.max_output_bytes) {
        return Err(ToolError::invalid(
            "command output limit is out of bounds",
        ));
    }
    Ok(())
}

fn validate_network(input: &NetworkDiagnoseInput) -> Result<(), ToolError> {
    match input {
        NetworkDiagnoseInput::Connectivity {} => Ok(()),
        NetworkDiagnoseInput::Dns { name, .. } => {
            bounded(name, 1, 4096, "DNS name is out of bounds")
        }
        NetworkDiagnoseInput::Tcp {
            host,
            port,
            timeout_ms,
        } => {
            bounded(host, 1, 4096, "TCP host is out of bounds")?;
            if *port == 0 || !(100..=60_000).contains(timeout_ms) {
                return Err(ToolError::invalid("TCP parameters are out of bounds"));
            }
            Ok(())
        }
        NetworkDiagnoseInput::Tls {
            host,
            port,
            server_name,
            timeout_ms,
        } => {
            bounded(host, 1, 4096, "TLS host is out of bounds")?;
            if let Some(server_name) = server_name {
                bounded(server_name, 1, 4096, "TLS server_name is out of bounds")?;
            }
            if *port == 0 || !(100..=60_000).contains(timeout_ms) {
                return Err(ToolError::invalid("TLS parameters are out of bounds"));
            }
            Ok(())
        }
        NetworkDiagnoseInput::Route { destination_ip } => {
            bounded(destination_ip, 1, 64, "route destination is out of bounds")
        }
    }
}

fn validate_visual(input: &VisualInteractInput) -> Result<(), ToolError> {
    match input {
        VisualInteractInput::Tap { .. } | VisualInteractInput::LongPress { .. } => Ok(()),
        VisualInteractInput::Swipe { duration_ms, .. } => {
            if !(1..=10_000).contains(duration_ms) {
                return Err(ToolError::invalid("swipe duration is out of bounds"));
            }
            Ok(())
        }
        VisualInteractInput::Text { text, .. } => {
            bounded(text, 0, 65_536, "visual text is out of bounds")
        }
        VisualInteractInput::Key { .. } => Ok(()),
    }
}

/// Longest wait an element step may observe for; the execution budget still bounds the whole run.
pub const MAX_ELEMENT_WAIT_MS: u64 = 60_000;

fn validate_element(input: &AutomationElementInput) -> Result<(), ToolError> {
    bounded(
        &input.value,
        1,
        1024,
        "element match value is out of bounds",
    )?;
    match (input.operation, &input.text) {
        (ElementOperation::Text, Some(text)) => {
            bounded(text, 0, 65_536, "element text is out of bounds")?;
        }
        (ElementOperation::Text, None) => {
            return Err(ToolError::invalid("element text operation requires text"));
        }
        (_, Some(_)) => {
            return Err(ToolError::invalid(
                "element text is accepted only for the text operation",
            ));
        }
        (_, None) => {}
    }
    if input.wait_ms > MAX_ELEMENT_WAIT_MS {
        return Err(ToolError::invalid("element wait is out of bounds"));
    }
    Ok(())
}

fn validate_launch(input: &AndroidLaunchInput) -> Result<(), ToolError> {
    match input {
        AndroidLaunchInput::Package { package_name } => package(package_name),
        AndroidLaunchInput::Component {
            package_name,
            class_name,
        } => {
            package(package_name)?;
            class(class_name)
        }
    }
}

fn validate_clipboard(input: &AndroidClipboardInput) -> Result<(), ToolError> {
    match input {
        AndroidClipboardInput::Write { text } if text.len() > 65_536 => {
            Err(ToolError::invalid("clipboard text is out of bounds"))
        }
        _ => Ok(()),
    }
}

fn validate_call(call: &AutomationCompatibleCall) -> Result<(), ToolError> {
    match call {
        AutomationCompatibleCall::Filesystem {
            call: AutomationFilesystemCall::Manage(input),
        } => validate_manage(input),
        AutomationCompatibleCall::Filesystem {
            call: AutomationFilesystemCall::Download(input),
        } => validate_download(input),
        AutomationCompatibleCall::Command {
            call: AutomationCommandCall::Run(input),
        } => validate_command(input),
        AutomationCompatibleCall::Network {
            call: AutomationNetworkCall::Diagnose(input),
        } => validate_network(input),
        AutomationCompatibleCall::Visual {
            call: AutomationVisualCall::Interact(input),
        } => validate_visual(input),
        AutomationCompatibleCall::Visual {
            call: AutomationVisualCall::Element(input),
        } => validate_element(input),
        AutomationCompatibleCall::Android {
            call: AutomationAndroidCall::Launch(input),
        } => validate_launch(input),
        AutomationCompatibleCall::Android {
            call: AutomationAndroidCall::Clipboard(input),
        } => validate_clipboard(input),
    }
}

fn validate_condition(condition: &crate::tools::automation_types::AutomationCondition) -> Result<(), ToolError> {
    bounded(
        &condition.key,
        1,
        64,
        "Automation condition key is out of bounds",
    )?;
    match (condition.operator, &condition.value) {
        (ConditionOperator::Exists, None) => Ok(()),
        (ConditionOperator::Exists, Some(_)) => {
            Err(ToolError::invalid("exists condition must omit its value"))
        }
        (_, Some(value)) => scalar(value),
        (_, None) => Err(ToolError::invalid(
            "non-exists condition requires a value",
        )),
    }
}

const LEGACY_VISUAL_AUTOMATION_REASON: &str =
    "replace legacy visual node targets before running this Automation";

pub fn require_runnable_automation_action(action: &AutomationAction) -> Result<(), ToolError> {
    if matches!(action, AutomationAction::LegacyVisual { .. }) {
        return Err(ToolError::new(
            crate::tools::error::ErrorCode::Unsupported,
            LEGACY_VISUAL_AUTOMATION_REASON,
        ));
    }
    Ok(())
}

fn walk(action: &AutomationAction) -> Result<AutomationMetrics, ToolError> {
    let leaf = || AutomationMetrics {
        depth: 1,
        nodes: 1,
        expanded_visits: 1,
    };
    let metrics = match action {
        AutomationAction::LegacyVisual { .. } => {
            return Err(ToolError::invalid(LEGACY_VISUAL_AUTOMATION_REASON));
        }
        AutomationAction::Call { call, .. } => {
            validate_call(call)?;
            leaf()
        }
        AutomationAction::Agent { agent, prompt } => {
            if agent.trim().is_empty() || prompt.trim().is_empty() {
                return Err(ToolError::invalid(
                    "an automation agent step needs an agent and prompt",
                ));
            }
            leaf()
        }
        AutomationAction::Delay { duration_ms } => {
            if !(1..=86_400_000).contains(duration_ms) {
                return Err(ToolError::invalid("Automation delay is out of bounds"));
            }
            leaf()
        }
        AutomationAction::SetState { key, value } => {
            bounded(key, 1, 64, "Automation state key is out of bounds")?;
            scalar(value)?;
            leaf()
        }
        AutomationAction::Sequence { children } => {
            if !(1..=64).contains(&children.len()) {
                return Err(ToolError::invalid(
                    "Automation sequence child count is out of bounds",
                ));
            }
            let mut result = leaf();
            for child in children {
                let child = walk(child)?;
                result.depth =
                    result.depth.max(child.depth.checked_add(1).ok_or_else(|| {
                        ToolError::invalid("Automation depth arithmetic overflow")
                    })?);
                result.nodes = result
                    .nodes
                    .checked_add(child.nodes)
                    .ok_or_else(|| ToolError::invalid("Automation node arithmetic overflow"))?;
                result.expanded_visits = result
                    .expanded_visits
                    .checked_add(child.expanded_visits)
                    .ok_or_else(|| ToolError::invalid("Automation visit arithmetic overflow"))?;
            }
            result
        }
        AutomationAction::Conditional {
            condition,
            then,
            else_action,
        } => {
            validate_condition(condition)?;
            let then_metrics = walk(then)?;
            let else_metrics = else_action
                .as_deref()
                .map(walk)
                .transpose()?
                .unwrap_or(leaf());
            AutomationMetrics {
                depth: 1_u32
                    .checked_add(then_metrics.depth.max(else_metrics.depth))
                    .ok_or_else(|| ToolError::invalid("Automation depth arithmetic overflow"))?,
                nodes: 1_u32
                    .checked_add(then_metrics.nodes)
                    .and_then(|value| {
                        value.checked_add(if else_action.is_some() {
                            else_metrics.nodes
                        } else {
                            0
                        })
                    })
                    .ok_or_else(|| ToolError::invalid("Automation node arithmetic overflow"))?,
                expanded_visits: 1_u64
                    .checked_add(then_metrics.expanded_visits.max(if else_action.is_some() {
                        else_metrics.expanded_visits
                    } else {
                        0
                    }))
                    .ok_or_else(|| ToolError::invalid("Automation visit arithmetic overflow"))?,
            }
        }
        AutomationAction::Repeat {
            count,
            action,
            delay_ms,
        } => {
            if !(1..=1000).contains(count) || *delay_ms > 86_400_000 {
                return Err(ToolError::invalid("Automation repeat is out of bounds"));
            }
            let child = walk(action)?;
            AutomationMetrics {
                depth: child
                    .depth
                    .checked_add(1)
                    .ok_or_else(|| ToolError::invalid("Automation depth arithmetic overflow"))?,
                nodes: child
                    .nodes
                    .checked_add(1)
                    .ok_or_else(|| ToolError::invalid("Automation node arithmetic overflow"))?,
                expanded_visits: child
                    .expanded_visits
                    .checked_mul(u64::from(*count))
                    .and_then(|value| value.checked_add(1))
                    .ok_or_else(|| ToolError::invalid("Automation visit arithmetic overflow"))?,
            }
        }
    };
    if metrics.depth > MAX_AUTOMATION_DEPTH
        || metrics.nodes > MAX_AUTOMATION_NODES
        || metrics.expanded_visits > MAX_EXPANDED_VISITS
    {
        return Err(ToolError::invalid(
            "Automation action tree exceeds structural bounds",
        ));
    }
    Ok(metrics)
}

pub fn validate_automation(automation: &Automation) -> Result<AutomationMetrics, ToolError> {
    bounded(&automation.name, 1, 128, "Automation name is out of bounds")?;
    if automation.revision == 0 {
        return Err(ToolError::invalid("Automation revision must start at 1"));
    }
    state(&automation.state)?;
    match &automation.trigger {
        AutomationTrigger::At { at } => {
            bounded(at, 1, 64, "Automation at instant is out of bounds")?;
        }
        AutomationTrigger::Interval { every_ms } => {
            if !(60_000..=2_592_000_000).contains(every_ms) {
                return Err(ToolError::invalid("Automation interval is out of bounds"));
            }
        }
        AutomationTrigger::Rrule { rrule, timezone } => {
            bounded(rrule, 1, 4096, "Automation RRULE is out of bounds")?;
            bounded(timezone, 1, 255, "Automation timezone is out of bounds")?;
        }
        AutomationTrigger::Event { name, r#match } => {
            if !matches!(name.as_str(), "runtime.ready" | "network.default_changed") {
                return Err(ToolError::invalid("Automation event is not registered"));
            }
            if let Some(values) = r#match {
                if values.len() > 32 {
                    return Err(ToolError::invalid(
                        "Automation event match contains more than 32 fields",
                    ));
                }
                for (key, value) in values {
                    bounded(key, 1, 64, "Automation event key is out of bounds")?;
                    scalar(value)?;
                }
            }
        }
    }
    if let AutomationAction::LegacyVisual { original_action } = &automation.action {
        if automation.enabled {
            require_runnable_automation_action(&automation.action)?;
        }
        if !original_action.is_object() {
            return Err(ToolError::invalid("legacy Automation action must be an object"));
        }
        return Ok(AutomationMetrics {
            depth: 1,
            nodes: 1,
            expanded_visits: 0,
        });
    }
    walk(&automation.action)
}

pub fn evaluate_condition(
    condition: &crate::tools::automation_types::AutomationCondition,
    values: &BTreeMap<String, ScalarValue>,
) -> bool {
    let observed = values.get(&condition.key);
    match condition.operator {
        ConditionOperator::Exists => observed.is_some(),
        ConditionOperator::Equals => observed
            .zip(condition.value.as_ref())
            .is_some_and(|(observed, expected)| observed == expected),
        ConditionOperator::NotEquals => observed
            .zip(condition.value.as_ref())
            .is_some_and(|(observed, expected)| observed != expected),
        ConditionOperator::GreaterThan => match (observed, condition.value.as_ref()) {
            (Some(ScalarValue::Integer(observed)), Some(ScalarValue::Integer(expected))) => {
                observed > expected
            }
            _ => false,
        },
        ConditionOperator::LessThan => match (observed, condition.value.as_ref()) {
            (Some(ScalarValue::Integer(observed)), Some(ScalarValue::Integer(expected))) => {
                observed < expected
            }
            _ => false,
        },
    }
}
