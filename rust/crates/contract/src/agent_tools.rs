//! Inputs of the tools the agent subsystem implements itself (agent.md §3.2). Each call is
//! `{action, input}`, like the Runtime tools, so one projection serves both.

use crate::UuidV4;
use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "input",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum AskUserCall {
    Ask(AskUserInput),
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskUserInput {
    pub question: String,
    /// Short choices; the user can always answer in their own words.
    #[serde(default)]
    #[schemars(length(max = 6))]
    pub options: Vec<String>,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "input",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SkillCall {
    Load(SkillLoadInput),
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillLoadInput {
    pub name: String,
    /// A file inside the skill, relative to its directory; absent: `SKILL.md`.
    #[serde(default)]
    pub file: Option<String>,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "input",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum FetchCall {
    Get(FetchGetInput),
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchGetInput {
    /// An http(s) URL.
    pub url: String,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "input",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SessionCall {
    List(SessionListInput),
    Read(SessionReadInput),
    Create(SessionCreateInput),
    Rename(SessionRenameInput),
    Compact(SessionTargetInput),
    Stop(SessionTargetInput),
    Delete(SessionTargetInput),
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionListInput {}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionReadInput {
    pub id: UuidV4,
    /// Read records before this sequence number; absent: the latest ones.
    #[serde(default)]
    pub before_seq: Option<u64>,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCreateInput {
    /// The first message of the new conversation, which starts running at once.
    pub prompt: String,
    /// An agent name; absent: the default agent.
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRenameInput {
    pub id: UuidV4,
    pub title: String,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionTargetInput {
    pub id: UuidV4,
}

/// The input schema of one agent-implemented tool, by name.
pub fn agent_tool_schema(name: &str) -> Option<Schema> {
    Some(match name {
        "ask_user" => schema_for!(AskUserCall),
        "skill" => schema_for!(SkillCall),
        "fetch" => schema_for!(FetchCall),
        "session" => schema_for!(SessionCall),
        _ => return None,
    })
}
