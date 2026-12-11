use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};

fn d100() -> u32 {
    100
}

fn d50() -> u32 {
    50
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", content = "input")]
pub enum AndroidCall {
    #[serde(rename = "package")]
    Package(AndroidPackageInput),
    #[serde(rename = "launch")]
    Launch(AndroidLaunchInput),
    #[serde(rename = "intent")]
    Intent(AndroidIntentInput),
    #[serde(rename = "clipboard")]
    Clipboard(AndroidClipboardInput),
    #[serde(rename = "notification")]
    Notification(AndroidNotificationInput),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum AndroidPackageInput {
    #[serde(rename = "inspect")]
    Inspect { package_name: String },
    #[serde(rename = "list")]
    List {
        #[serde(default)]
        include_system: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        after_package: Option<String>,
        #[serde(default = "d100")]
        limit: u32,
    },
    #[serde(rename = "force_stop")]
    ForceStop { package_name: String },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum AndroidLaunchInput {
    #[serde(rename = "package")]
    Package { package_name: String },
    #[serde(rename = "component")]
    Component {
        package_name: String,
        class_name: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, untagged)]
pub enum IntentExtraValue {
    Boolean(bool),
    Integer(i64),
    String(String),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum AndroidIntentInput {
    #[serde(rename = "view")]
    View {
        data_uri: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        package_name: Option<String>,
    },
    #[serde(rename = "explicit_activity")]
    ExplicitActivity {
        package_name: String,
        class_name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        data_uri: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        extras: Option<BTreeMap<String, IntentExtraValue>>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum AndroidClipboardInput {
    #[serde(rename = "read")]
    Read {},
    #[serde(rename = "write")]
    Write { text: String },
    #[serde(rename = "clear")]
    Clear {},
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum AndroidNotificationInput {
    #[serde(rename = "list")]
    List {
        #[serde(default = "d50")]
        limit: u32,
    },
    #[serde(rename = "get")]
    Get { notification_ref: String },
    #[serde(rename = "dismiss")]
    Dismiss { notification_ref: String },
    #[serde(rename = "invoke_action")]
    InvokeAction {
        notification_ref: String,
        action_index: u8,
    },
}
