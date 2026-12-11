use serde::{Deserialize, Serialize};

string_enum!(ContextDetail{Compact=>"compact",Full=>"full"});
#[allow(clippy::derivable_impls)]
impl Default for ContextDetail {
    fn default() -> Self {
        Self::Compact
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", content = "input")]
pub enum ContextCall {
    #[serde(rename = "status")]
    Status(ContextStatusInput),
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextStatusInput {
    /// Both detail levels return the same status.
    #[serde(default)]
    pub detail: ContextDetail,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextStatus {
    pub version: u64,
    pub sdk_int: u32,
    pub host_generation: u64,
}
