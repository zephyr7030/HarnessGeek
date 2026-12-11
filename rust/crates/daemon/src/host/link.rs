//! The frames between the App and the daemon (architecture.md §6). Every frame after the two
//! hellos is one [LinkFrame]; the App allocates request ids and the daemon allocates reverse
//! request ids, in separate spaces.

use crate::id::UuidV4;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const LINK_PROTOCOL_VERSION: u32 = 1;
pub const DAEMON_ROLE: &str = "harnessgeekd";
pub const FRONTEND_ROLE: &str = "frontend";
pub const FRONTEND_VISIBILITY: &str = "frontend.visibility";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonHello {
    pub protocol_version: u32,
    pub role: String,
    pub module_id: String,
    pub version_name: String,
    pub version_code: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontendHello {
    pub protocol_version: u32,
    pub role: String,
    pub package: String,
}

/// The visibility of the App's activity, reported on each authenticated connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontendVisibility {
    pub visible: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LinkFrame {
    /// App → daemon.
    Request {
        id: u64,
        operation: String,
        #[serde(default)]
        payload: Value,
    },
    /// daemon → App, answering the request with the same id.
    Response { id: u64, payload: Value },
    /// daemon → App. `seq` orders one session's events (`session_id` null: the global stream);
    /// the App drops events whose `seq` is not above the snapshot it holds.
    Event {
        session_id: Option<UuidV4>,
        seq: u64,
        event: String,
        payload: Value,
    },
    /// daemon → App.
    ReverseRequest {
        id: u64,
        operation: String,
        #[serde(default)]
        payload: Value,
    },
    /// App → daemon, answering the reverse request with the same id.
    ReverseResponse { id: u64, payload: Value },
}

#[cfg(unix)]
pub(crate) mod server;
