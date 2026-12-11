use serde::{Deserialize, Serialize};

pub const SESSION_NOTIFICATION: &str = "notification.session";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionNotificationResult {
    /// False if the activity became visible before the App could post the notification.
    pub posted: bool,
}
