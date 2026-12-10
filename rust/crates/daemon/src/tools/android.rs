//! `android`: packages through the package manager, launches, intents, the clipboard and
//! notifications through the framework helper.

use super::{Tools, run};
use crate::HelperFamily;
use contract::{
    AndroidCall, AndroidClipboardInput, AndroidIntentInput, AndroidLaunchInput,
    AndroidNotificationInput, AndroidPackageInput, ErrorCode, IntentExtraValue,
};
use domain::DomainError;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const PACKAGE_TIMEOUT: Duration = Duration::from_secs(15);
const PACKAGE_LIST_MAX_BYTES: u64 = 8 << 20;
const PACKAGE_NAME_MAX_BYTES: usize = 255;
const CLASS_NAME_MAX_BYTES: usize = 512;
const URI_MAX_BYTES: usize = 4_096;
const EXTRAS_MAX_KEYS: usize = 32;
const EXTRA_KEY_MAX_BYTES: usize = 128;
const EXTRA_STRING_MAX_BYTES: usize = 4_096;
const CLIPBOARD_MAX_BYTES: usize = 65_536;
const REF_TTL_MS: u64 = 300_000;
const REF_LIMIT: usize = 256;
const TITLE_MAX_BYTES: usize = 256;
const TEXT_MAX_BYTES: usize = 512;
const ACTION_TITLE_MAX_BYTES: usize = 512;
const ACTIONS_MAX: usize = 32;

pub(super) fn call(tools: &Tools, call: &AndroidCall) -> Result<Value, DomainError> {
    match call {
        AndroidCall::Package(input) => package(input),
        AndroidCall::Launch(input) => launch(tools, input),
        AndroidCall::Intent(input) => intent(tools, input),
        AndroidCall::Clipboard(input) => clipboard(tools, input),
        AndroidCall::Notification(input) => notification(tools, input),
    }
}

fn package(input: &AndroidPackageInput) -> Result<Value, DomainError> {
    match input {
        AndroidPackageInput::Inspect { package_name } => {
            package_name_valid(package_name)?;
            let package = inventory(true)?
                .into_iter()
                .find(|package| package["package_name"] == package_name.as_str())
                .ok_or_else(|| {
                    DomainError::new(ErrorCode::NotFound, "package is absent for user 0")
                })?;
            Ok(json!({"operation": "inspect", "package": package}))
        }
        AndroidPackageInput::List {
            include_system,
            after_package,
            limit,
        } => {
            if !(1..=200).contains(limit) {
                return Err(DomainError::invalid("package list limit is out of range"));
            }
            if let Some(after) = after_package {
                package_name_valid(after)?;
            }
            let mut remaining = inventory(*include_system)?
                .into_iter()
                .filter(|package| {
                    after_package.as_deref().is_none_or(|after| {
                        package["package_name"]
                            .as_str()
                            .is_some_and(|name| name > after)
                    })
                })
                .collect::<Vec<_>>();
            let truncated = remaining.len() > *limit as usize;
            remaining.truncate(*limit as usize);
            let mut result =
                json!({"operation": "list", "packages": remaining, "truncated": truncated});
            if truncated {
                result["next_after_package"] = remaining
                    .last()
                    .map_or(Value::Null, |last| last["package_name"].clone());
            }
            Ok(result)
        }
        AndroidPackageInput::ForceStop { package_name } => {
            package_name_valid(package_name)?;
            if package_name == crate::build_identity().frontend_package {
                return Err(DomainError::invalid(
                    "force-stop cannot target the running HarnessGeek package",
                ));
            }
            run(
                "/system/bin/am",
                &["force-stop", "--user", "0", package_name],
                PACKAGE_TIMEOUT,
                PACKAGE_LIST_MAX_BYTES,
            )?;
            Ok(json!({"operation": "force_stop", "package_name": package_name, "completed": true}))
        }
    }
}

/// The user-0 packages as `{package_name, version_code, system}`, sorted by name.
fn inventory(include_system: bool) -> Result<Vec<Value>, DomainError> {
    let mut packages = BTreeMap::new();
    let selectors: &[(&str, bool)] = if include_system {
        &[("-3", false), ("-s", true)]
    } else {
        &[("-3", false)]
    };
    for (selector, system) in selectors {
        let output = run(
            "/system/bin/cmd",
            &[
                "package",
                "list",
                "packages",
                selector,
                "--show-versioncode",
                "--user",
                "0",
            ],
            PACKAGE_TIMEOUT,
            PACKAGE_LIST_MAX_BYTES,
        )?;
        let malformed = || DomainError::new(ErrorCode::IoError, "the package list is malformed");
        for line in std::str::from_utf8(&output)
            .map_err(|_| malformed())?
            .lines()
        {
            let (name, version) = line
                .strip_prefix("package:")
                .and_then(|rest| rest.split_once(" versionCode:"))
                .ok_or_else(malformed)?;
            let version_code = version.parse::<u64>().map_err(|_| malformed())?;
            packages.insert(
                name.to_owned(),
                json!({"package_name": name, "version_code": version_code, "system": system}),
            );
        }
    }
    Ok(packages.into_values().collect())
}

fn launch(tools: &Tools, input: &AndroidLaunchInput) -> Result<Value, DomainError> {
    let (request, result, missing) = match input {
        AndroidLaunchInput::Package { package_name } => {
            package_name_valid(package_name)?;
            (
                json!({"operation": "launch_package", "package_name": package_name}),
                json!({"launched": true, "package_name": package_name}),
                (
                    "package is not installed or has no launchable activity",
                    format!("package is not installed: {package_name}"),
                ),
            )
        }
        AndroidLaunchInput::Component {
            package_name,
            class_name,
        } => {
            package_name_valid(package_name)?;
            class_name_valid(class_name)?;
            let component = json!({"package_name": package_name, "class_name": class_name});
            (
                json!({"operation": "launch_component", "package_name": package_name, "class_name": class_name}),
                json!({"launched": true, "package_name": package_name, "component": component}),
                (
                    "package or activity is not installed",
                    format!("package or activity is not installed: {package_name}/{class_name}"),
                ),
            )
        }
    };
    completed(tools.helper.request(HelperFamily::Launch, request)).map_err(|mut error| {
        if error.code == ErrorCode::NotFound {
            error.reason = missing.0;
            error.peer_reason = Some(missing.1);
        }
        error
    })?;
    Ok(result)
}

fn intent(tools: &Tools, input: &AndroidIntentInput) -> Result<Value, DomainError> {
    let mut request = serde_json::to_value(input).map_err(|_| {
        DomainError::new(ErrorCode::InternalError, "intent request encoding failed")
    })?;
    let result = match input {
        AndroidIntentInput::View {
            data_uri,
            package_name,
        } => {
            uri_valid(data_uri)?;
            if let Some(package_name) = package_name {
                package_name_valid(package_name)?;
            }
            request["operation"] = json!("start_view_intent");
            let mut result = json!({"started": true, "operation": "view"});
            if let Some(package_name) = package_name {
                result["package_name"] = json!(package_name);
            }
            result
        }
        AndroidIntentInput::ExplicitActivity {
            package_name,
            class_name,
            data_uri,
            extras,
            ..
        } => {
            package_name_valid(package_name)?;
            class_name_valid(class_name)?;
            if let Some(data_uri) = data_uri {
                uri_valid(data_uri)?;
            }
            let extras = extras.iter().flatten();
            if extras.clone().count() > EXTRAS_MAX_KEYS {
                return Err(DomainError::invalid("intent extras exceed the key limit"));
            }
            for (key, value) in extras {
                if key.is_empty() || key.len() > EXTRA_KEY_MAX_BYTES {
                    return Err(DomainError::invalid("intent extra key is out of bounds"));
                }
                if matches!(value, IntentExtraValue::String(text) if text.len() > EXTRA_STRING_MAX_BYTES)
                {
                    return Err(DomainError::invalid("intent extra string is out of bounds"));
                }
            }
            request["operation"] = json!("start_explicit_activity");
            json!({
                "started": true,
                "operation": "explicit_activity",
                "package_name": package_name,
                "component": {"package_name": package_name, "class_name": class_name},
            })
        }
    };
    completed(tools.helper.request(HelperFamily::Launch, request))?;
    Ok(result)
}

fn clipboard(tools: &Tools, input: &AndroidClipboardInput) -> Result<Value, DomainError> {
    match input {
        AndroidClipboardInput::Read {} => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Read {
                #[serde(default)]
                text: Option<String>,
            }
            let read: Read =
                serde_json::from_value(tools.helper.clipboard("read", &json!({}), None)?)
                    .map_err(|_| invalid_response())?;
            match read.text.filter(|text| !text.is_empty()) {
                Some(text) if text.len() > CLIPBOARD_MAX_BYTES => Err(DomainError::new(
                    ErrorCode::ResourceLimit,
                    "clipboard text exceeds its bound",
                )),
                Some(text) => Ok(json!({"operation": "read", "has_text": true, "text": text})),
                None => Ok(json!({"operation": "read", "has_text": false})),
            }
        }
        AndroidClipboardInput::Write { text } => {
            if text.len() > CLIPBOARD_MAX_BYTES {
                return Err(DomainError::invalid("clipboard text exceeds its bound"));
            }
            completed(
                tools
                    .helper
                    .clipboard("write", &json!({"text": text}), None),
            )?;
            Ok(json!({"operation": "write", "written": true}))
        }
        AndroidClipboardInput::Clear {} => {
            completed(tools.helper.clipboard("clear", &json!({}), None))?;
            Ok(json!({"operation": "clear", "cleared": true}))
        }
    }
}

/// A posted notification as the helper reports it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Posted {
    key: String,
    generation: u64,
    package_name: String,
    #[serde(default)]
    posted_at_ms: Option<u64>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    text: Option<String>,
    action_count: u32,
    actions: Vec<PostedAction>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PostedAction {
    #[serde(default)]
    title: Option<String>,
    requires_remote_input: bool,
}

/// What a notification reference names, and since when.
struct Named {
    key: String,
    generation: u64,
    created_ms: u64,
}

/// Notification references: each names one posted generation of a notification for
/// `REF_TTL_MS`. A reference whose notification was replaced or removed answers
/// `STALE_REFERENCE` until it would have expired.
#[derive(Default)]
pub(super) struct Notifications {
    live: Mutex<BTreeMap<String, Named>>,
    stale: Mutex<BTreeMap<String, u64>>,
}

impl Notifications {
    fn expire(&self, now: u64) {
        let alive = |created: u64| created + REF_TTL_MS > now;
        lock(&self.live).retain(|_, named| alive(named.created_ms));
        lock(&self.stale).retain(|_, created| alive(*created));
    }

    fn retire(&self, reference: &str) {
        if let Some(named) = lock(&self.live).remove(reference) {
            lock(&self.stale).insert(reference.to_owned(), named.created_ms);
        }
    }

    /// Retires every reference whose notification is no longer posted as it was.
    fn observe(&self, posted: &[Posted], now: u64) {
        self.expire(now);
        let gone = lock(&self.live)
            .iter()
            .filter(|(_, named)| {
                !posted
                    .iter()
                    .any(|entry| entry.key == named.key && entry.generation == named.generation)
            })
            .map(|(reference, _)| reference.clone())
            .collect::<Vec<_>>();
        gone.iter().for_each(|reference| self.retire(reference));
    }

    /// The reference for `entry`, reusing a live one; the oldest are dropped past `REF_LIMIT`.
    fn name(&self, entry: &Posted, now: u64) -> (String, u64) {
        let mut live = lock(&self.live);
        if let Some((reference, named)) = live
            .iter()
            .find(|(_, named)| named.key == entry.key && named.generation == entry.generation)
        {
            return (reference.clone(), named.created_ms);
        }
        while live.len() >= REF_LIMIT {
            let Some(oldest) = live
                .iter()
                .min_by_key(|(_, named)| named.created_ms)
                .map(|(reference, _)| reference.clone())
            else {
                break;
            };
            live.remove(&oldest);
        }
        let reference = uuid::Uuid::new_v4().hyphenated().to_string();
        live.insert(
            reference.clone(),
            Named {
                key: entry.key.clone(),
                generation: entry.generation,
                created_ms: now,
            },
        );
        (reference, now)
    }

    /// The notification `reference` names, as `(key, generation, created_ms)`.
    fn resolve(&self, reference: &str, now: u64) -> Result<(String, u64, u64), DomainError> {
        self.expire(now);
        if let Some(named) = lock(&self.live).get(reference) {
            return Ok((named.key.clone(), named.generation, named.created_ms));
        }
        Err(if lock(&self.stale).contains_key(reference) {
            stale_reference()
        } else {
            DomainError::new(
                ErrorCode::NotFound,
                "notification reference is unknown or expired",
            )
        })
    }
}

fn notification(tools: &Tools, input: &AndroidNotificationInput) -> Result<Value, DomainError> {
    let references = &tools.notifications;
    let now = now_ms();
    match input {
        AndroidNotificationInput::List { limit } => {
            if !(1..=100).contains(limit) {
                return Err(DomainError::invalid(
                    "notification list limit is out of range",
                ));
            }
            let mut posted = snapshot(tools)?;
            posted.sort_by(|left, right| {
                right
                    .posted_at_ms
                    .cmp(&left.posted_at_ms)
                    .then_with(|| left.key.cmp(&right.key))
            });
            references.observe(&posted, now);
            let notifications = posted
                .iter()
                .take(*limit as usize)
                .map(|entry| {
                    let (reference, created) = references.name(entry, now);
                    summary(entry, &reference, created)
                })
                .collect::<Vec<_>>();
            Ok(json!({"operation": "list", "notifications": notifications}))
        }
        AndroidNotificationInput::Get { notification_ref } => {
            let (key, generation, created) = references.resolve(notification_ref, now)?;
            let posted = snapshot(tools)?;
            references.observe(&posted, now);
            let entry = posted
                .iter()
                .find(|entry| entry.key == key && entry.generation == generation)
                .ok_or_else(stale_reference)?;
            let actions = entry
                .actions
                .iter()
                .take(ACTIONS_MAX)
                .enumerate()
                .map(|(index, action)| {
                    let mut value = json!({"index": index, "requires_remote_input": action.requires_remote_input});
                    if let Some(title) = bounded(action.title.as_deref(), ACTION_TITLE_MAX_BYTES) {
                        value["title"] = json!(title);
                    }
                    value
                })
                .collect::<Vec<_>>();
            Ok(json!({
                "operation": "get",
                "notification": summary(entry, notification_ref, created),
                "actions": actions,
                "actions_truncated": entry.action_count as usize > ACTIONS_MAX,
            }))
        }
        AndroidNotificationInput::Dismiss { notification_ref } => {
            let (key, generation, _) = references.resolve(notification_ref, now)?;
            act(
                tools,
                notification_ref,
                json!({"operation": "notification_dismiss", "key": key, "generation": generation}),
            )?;
            Ok(
                json!({"operation": "dismiss", "notification_ref": notification_ref, "dismissed": true}),
            )
        }
        AndroidNotificationInput::InvokeAction {
            notification_ref,
            action_index,
        } => {
            if *action_index > 31 {
                return Err(DomainError::invalid(
                    "notification action index is out of range",
                ));
            }
            let (key, generation, _) = references.resolve(notification_ref, now)?;
            act(
                tools,
                notification_ref,
                json!({
                    "operation": "notification_invoke",
                    "key": key,
                    "generation": generation,
                    "action_index": action_index,
                }),
            )?;
            Ok(json!({
                "operation": "invoke_action",
                "notification_ref": notification_ref,
                "action_index": action_index,
                "invoked": true,
            }))
        }
    }
}

/// Sends one notification action; a notification gone since retires its reference.
fn act(tools: &Tools, reference: &str, request: Value) -> Result<(), DomainError> {
    completed(tools.helper.request(HelperFamily::Notifications, request)).inspect_err(|error| {
        if error.code == ErrorCode::StaleReference {
            tools.notifications.retire(reference);
        }
    })
}

fn snapshot(tools: &Tools) -> Result<Vec<Posted>, DomainError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Snapshot {
        notifications: Vec<Posted>,
    }
    let snapshot: Snapshot = serde_json::from_value(tools.helper.request(
        HelperFamily::Notifications,
        json!({"operation": "notification_snapshot"}),
    )?)
    .map_err(|_| invalid_response())?;
    if snapshot.notifications.len() > REF_LIMIT {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "notification snapshot exceeds its bound",
        ));
    }
    Ok(snapshot.notifications)
}

fn summary(entry: &Posted, reference: &str, created_ms: u64) -> Value {
    let mut value = json!({
        "notification_ref": reference,
        "expires_at": instant(created_ms + REF_TTL_MS),
        "package_name": entry.package_name,
        "action_count": entry.action_count,
    });
    if let Some(posted) = entry.posted_at_ms {
        value["posted_at"] = json!(instant(posted));
    }
    if let Some(title) = bounded(entry.title.as_deref(), TITLE_MAX_BYTES) {
        value["title"] = json!(title);
    }
    if let Some(text) = bounded(entry.text.as_deref(), TEXT_MAX_BYTES) {
        value["text"] = json!(text);
    }
    value
}

fn instant(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn bounded(value: Option<&str>, max_bytes: usize) -> Option<&str> {
    let value = value?;
    let mut end = value.len().min(max_bytes);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    Some(&value[..end])
}

fn completed(result: Result<Value, DomainError>) -> Result<(), DomainError> {
    if result? != json!({"completed": true}) {
        return Err(invalid_response());
    }
    Ok(())
}

fn package_name_valid(value: &str) -> Result<(), DomainError> {
    let valid = !value.is_empty()
        && value.len() <= PACKAGE_NAME_MAX_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.');
    valid
        .then_some(())
        .ok_or_else(|| DomainError::invalid("package name is not a valid Android package name"))
}

fn class_name_valid(value: &str) -> Result<(), DomainError> {
    if value.is_empty() || value.len() > CLASS_NAME_MAX_BYTES || value.contains('\0') {
        return Err(DomainError::invalid("class name is out of bounds"));
    }
    Ok(())
}

fn uri_valid(value: &str) -> Result<(), DomainError> {
    if value.len() > URI_MAX_BYTES || value.contains('\0') {
        return Err(DomainError::invalid("URI is out of bounds"));
    }
    Ok(())
}

fn invalid_response() -> DomainError {
    DomainError::new(ErrorCode::IoError, "framework helper response is invalid")
}

fn stale_reference() -> DomainError {
    DomainError::new(ErrorCode::StaleReference, "notification reference is stale")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
