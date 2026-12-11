use crate::id::UuidV4;
use serde::{Deserialize, Serialize};

string_enum!(MotherTool { Context=>"context", Filesystem=>"filesystem", Command=>"command", Network=>"network", Visual=>"visual", Android=>"android", Automation=>"automation", TaskControl=>"task_control" });

string_enum!(TaskState { Created=>"created", Queued=>"queued", Running=>"running", Completed=>"completed", Failed=>"failed", Cancelled=>"cancelled", Interrupted=>"interrupted" });

fn d100() -> u32 {
    100
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", content = "input")]
pub enum TaskControlCall {
    #[serde(rename = "list")]
    List(TaskListInput),
    #[serde(rename = "get")]
    Get(TaskGetInput),
    #[serde(rename = "cancel")]
    Cancel(TaskGetInput),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskListInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub states: Option<Vec<TaskState>>,
    #[serde(default = "d100")]
    pub limit: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskGetInput {
    /// Task identifier returned by the initiating operation. Use that same identifier for get and cancel.
    pub task_id: UuidV4,

}
