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

pub const WEB_SEARCH_OPERATION: &str = "web_search";

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "input",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum WebSearchCall {
    Query(WebSearchInput),
}

/// Both the model's search input and the payload of a browser search request to the App.
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebSearchInput {
    #[schemars(length(min = 1))]
    pub query: String,
}

/// One row returned by a search skill or the App's browser. The response is an array of rows.
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebSearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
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
    /// The conversation; absent: this one.
    #[serde(default)]
    pub id: Option<UuidV4>,
    /// Only the record with this sequence number, such as a folded tool output's.
    #[serde(default)]
    pub seq: Option<u64>,
    /// Read records before this sequence number; absent: the latest ones.
    #[serde(default)]
    pub before_seq: Option<u64>,
    /// First wait up to this long for the conversation's run to end, to read its result.
    #[serde(default)]
    #[schemars(range(max = 600000))]
    pub wait_ms: Option<u64>,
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
        WEB_SEARCH_OPERATION => schema_for!(WebSearchCall),
        "session" => schema_for!(SessionCall),
        _ => return None,
    })
}
