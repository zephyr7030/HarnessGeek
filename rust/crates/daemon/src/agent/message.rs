use crate::id::UuidV4;
use serde::{Deserialize, Serialize};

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
