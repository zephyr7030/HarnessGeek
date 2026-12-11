use crate::id::UuidV4;
use serde::{Deserialize, Serialize};

pub const SESSION_NOTIFICATION: &str = "notification.session";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionNotificationKind {
    Question,
    Completed,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionNotification {
    pub session_id: UuidV4,
    pub kind: SessionNotificationKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionNotificationResult {
    /// False if the activity became visible before the App could post the notification.
    pub posted: bool,
}
