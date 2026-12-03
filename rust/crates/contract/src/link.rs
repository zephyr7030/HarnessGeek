//! The frames between the App and the daemon (architecture.md §6). Every frame after the two
//! hellos is one [LinkFrame]; the App allocates request ids and the daemon allocates reverse
//! request ids, in separate spaces.

use crate::UuidV4;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const LINK_PROTOCOL_VERSION: u32 = 1;
pub const DAEMON_ROLE: &str = "harnessgeekd";
pub const FRONTEND_ROLE: &str = "frontend";
pub const FRONTEND_VISIBILITY: &str = "frontend.visibility";
pub const SESSION_NOTIFICATION: &str = "notification.session";
pub const SESSION_IMAGE: &str = "session.image";
pub const SESSION_BLOBS_CHANGED: &str = "session_blobs_changed";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileListCursor {
    pub dir: bool,
    pub name: String,
}
pub const AGENT_READ: &str = "agents.read";
pub const AGENT_SAVE: &str = "agents.save";
pub const AGENT_DELETE: &str = "agents.delete";
pub const SKILL_READ: &str = "skills.read";
pub const SKILL_DELETE: &str = "skills.delete";
pub const SKILL_IMPORT_BEGIN: &str = "skills.import.begin";
pub const SKILL_IMPORT_APPEND: &str = "skills.import.append";
pub const SKILL_IMPORT_FINISH: &str = "skills.import.finish";
pub const SKILL_IMPORT_ABORT: &str = "skills.import.abort";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogName {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogDocument {
    pub text: String,
    pub builtin: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSaveRequest {
    /// The document read by the editor. Absent when creating an agent with the name in its header.
    pub original: Option<AgentEditSource>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentEditSource {
    pub name: String,
    pub document: CatalogDocument,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillImportTicket {
    pub id: UuidV4,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillImportChunk {
    pub id: UuidV4,
    /// A path relative to the archive root, or SKILL.md for a single file.
    pub path: String,
    pub offset: u64,
    pub data: String,
}

/// Read an image referenced by a transcript record in bounded chunks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionImageRequest {
    pub id: UuidV4,
    pub seq: u64,
    pub index: usize,
    pub offset: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionImageChunk {
    pub total_bytes: u64,
    pub data: String,
}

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
