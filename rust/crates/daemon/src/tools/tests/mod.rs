//! Tools tested through `Tools::call`, the entry the model, the App and automations share.
//! They need a Unix host; run them on the phone with `tools/device/run-tests.sh`.

mod automation;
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

/// Tools over a fresh data root, without a framework helper; removes the root when dropped.
struct Fixture {
    tools: Arc<Tools>,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("hg-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        Self { tools: open(&base), base }
    }

    /// Opens the same data root again, as a daemon restart does.
    fn reopen(&mut self) {
        self.tools = open(&self.base);
    }

    fn call(&self, tool: &str, action: &str, input: Value) -> Value {
        self.tools
            .call(tool, action, input)
            .unwrap_or_else(|error| panic!("{tool}.{action}: {error:?}"))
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
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
