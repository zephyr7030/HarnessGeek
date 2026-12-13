//! Tasks: listing, cancelling, a restart and the retention of architecture.md §5.3.

use super::Fixture;
use crate::error::{ErrorCode, ToolError};
use crate::tools::task_types::MotherTool;
use serde_json::{Value, json};
use std::time::Duration;

/// A task that runs until it is cancelled.
fn waiting(f: &Fixture) -> String {
    f.tools
        .tasks
        .start(MotherTool::Command, "run", |_, control, _| {
            while !control.sleep(Duration::from_millis(20)) {}
            Err(ToolError::new(ErrorCode::Cancelled, "cancelled"))
        })
        .unwrap()
}

fn finished(f: &Fixture) -> String {
    let id = f
        .tools
        .tasks
        .start(MotherTool::Command, "run", |_, _, _| Ok(json!({"done": true})))
        .unwrap();
    f.settled(&id);
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_task_is_listed_then_cancelled() {
    let f = Fixture::new();
    let done = finished(&f);
    assert_eq!(f.call("task_control", "get", json!({"task_id": done}))["result"], json!({"done": true}));
    let id = waiting(&f);
    let running = f.call("task_control", "list", json!({"states": ["running"], "limit": 5}));
    assert_eq!(running["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(running["tasks"][0]["task_id"], id.as_str());
    let cancelled = f.call("task_control", "cancel", json!({"task_id": id}));
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(cancelled["cancel_requested"], true);
    assert_eq!(cancelled["error"]["code"], "CANCELLED");
    assert_eq!(
        f.fails("task_control", "get", json!({"task_id": "00000000-0000-4000-8000-000000000000"})),
        ErrorCode::NotFound
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_interrupts_what_was_running() {
    let mut f = Fixture::new();
    let id = waiting(&f);
    let previous = std::sync::Arc::clone(&f.tools);
    f.reopen();
    let task = f.call("task_control", "get", json!({"task_id": id}));
    assert_eq!(task["state"], "interrupted");
    assert_eq!(task["error"]["code"], "IO_ERROR");
    previous.tasks.cancel_all();
}

#[tokio::test(flavor = "multi_thread")]
async fn settled_tasks_keep_seven_days_and_the_newest_two_hundred() {
    let mut f = Fixture::new();
    let old = finished(&f);
    let path = f.base.join(crate::tools::TASKS_FILE);
    let mut table: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    table[&old]["ended_at"] = json!("2020-01-01T00:00:00.000Z");
    std::fs::write(&path, table.to_string()).unwrap();
    f.reopen();
    assert_eq!(f.fails("task_control", "get", json!({"task_id": old})), ErrorCode::NotFound);

    let first = finished(&f);
    for _ in 0..200 {
        finished(&f);
    }
    let listed = f.call("task_control", "list", json!({"limit": 500}));
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 200);
    assert_eq!(f.fails("task_control", "get", json!({"task_id": first})), ErrorCode::NotFound);
}
