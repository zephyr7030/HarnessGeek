//! Tools tested through `Tools::call`, the entry the model, the App and automations share.
//! They need a Unix host; run them on the phone with `tools/device/run-tests.sh`.

mod automation;
mod command;
mod filesystem;
mod tasks;

use super::Tools;
use crate::error::ErrorCode;
use crate::platform::helper::FrameworkProvider;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// Tools over a fresh data root, without a framework helper. When dropped it stops the tasks of
/// every Tools it opened and waits for them, so no task thread writes into the root after it is
/// removed.
struct Fixture {
    tools: Arc<Tools>,
    /// Tools replaced by a restart, whose task threads may still run.
    replaced: Vec<Arc<Tools>>,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("hg-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        Self { tools: open(&base), replaced: Vec::new(), base }
    }

    /// Opens the same data root again, as a daemon restart does.
    fn reopen(&mut self) {
        let replaced = std::mem::replace(&mut self.tools, open(&self.base));
        self.replaced.push(replaced);
    }

    fn call(&self, tool: &str, action: &str, input: Value) -> Value {
        self.tools.call(tool, action, input).unwrap_or_else(|error| panic!("{tool}.{action}: {error:?}"))
    }

    fn fails(&self, tool: &str, action: &str, input: Value) -> ErrorCode {
        match self.tools.call(tool, action, input) {
            Ok(result) => panic!("{tool}.{action} succeeded: {result}"),
            Err(error) => error.code,
        }
    }

    fn path(&self, relative: &str) -> Value {
        json!({"type": "path", "value": format!("{}/files{relative}", self.base.display())})
    }

    fn file(&self, relative: &str) -> PathBuf {
        Path::new(&format!("{}/files{relative}", self.base.display())).to_path_buf()
    }

    /// The task once it settles.
    fn settled(&self, task_id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let task = self.call("task_control", "get", json!({"task_id": task_id}));
            if task["state"] != "running" && task["state"] != "queued" {
                return task;
            }
            assert!(Instant::now() < deadline, "{task_id} did not settle: {task}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn open(base: &Path) -> Arc<Tools> {
    let helper = Arc::new(FrameworkProvider::new(&base.join("module"), 37, false, Arc::new(|| {})));
    let tools = Tools::new(
        base.to_path_buf(),
        helper,
        base.join("framework.jar"),
        37,
        Box::new(|| {}),
        Box::new(|_, _| Ok(())),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    Arc::new(tools)
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for tools in self.replaced.iter().chain([&self.tools]) {
            tools.tasks.cancel_all();
            let _ = tools.tasks.wait_until_settled();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
