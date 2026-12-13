//! Tasks: tool calls that outlive their request. The table is held in memory and written whole to
//! `tasks.json` on every change; a task that was running when the daemon ended is interrupted.

use crate::error::ErrorCode;
use crate::tools::error::PublicError;
use crate::tools::task_types::{MotherTool, TaskState};
use crate::error::ToolError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

const RETENTION: Duration = Duration::from_secs(7 * 86_400);
const MAX_TERMINAL: usize = 200;
const TAIL_BYTES: usize = 16 * 1_024;
const CANCEL_WAIT: Duration = Duration::from_secs(10);

/// What a running task shares with whoever controls or reads it.
#[derive(Default)]
pub(crate) struct Control {
    cancelled: AtomicBool,
    /// A capture asked to end and keep what it has.
    stopping: AtomicBool,
    /// The latest stdout and stderr of a running command.
    tail: Mutex<[VecDeque<u8>; 2]>,
    /// Wakes a sleeping task when it is cancelled.
    wake: (Mutex<()>, Condvar),
    cancelled_async: tokio::sync::Notify,
}

impl Control {
    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) async fn wait_cancelled(&self) {
        loop {
            let wake = self.cancelled_async.notified();
            if self.cancelled() {
                return;
            }
            wake.await;
        }
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Sleeps for `duration` unless cancelled first; whether it was cancelled.
    pub(crate) fn sleep(&self, duration: Duration) -> bool {
        let deadline = Instant::now() + duration;
        let mut guard = lock(&self.wake.0);
        while !self.cancelled() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            guard = self
                .wake
                .1
                .wait_timeout(guard, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        true
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.cancelled_async.notify_waiters();
        let _guard = lock(&self.wake.0);
        self.wake.1.notify_all();
    }

    pub(crate) fn record(&self, stderr: bool, bytes: &[u8]) {
        let mut tails = lock(&self.tail);
        let tail = &mut tails[usize::from(stderr)];
        let incoming = &bytes[bytes.len().saturating_sub(TAIL_BYTES)..];
        let evicted = (tail.len() + incoming.len()).saturating_sub(TAIL_BYTES);
        tail.drain(..evicted);
        tail.extend(incoming);
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Task {
    task_id: String,
    state: TaskState,
    tool: MotherTool,
    action: String,
    created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_at: Option<String>,
    #[serde(default)]
    cancel_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<PublicError>,
    /// The process group a command runs in and its leader's start time, so a daemon that ended
    /// without stopping it can stop it on its next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<(i32, u64)>,
    #[serde(skip)]
    control: Option<Arc<Control>>,
}

impl Task {
    fn terminal(&self) -> bool {
        !matches!(
            self.state,
            TaskState::Created | TaskState::Queued | TaskState::Running
        )
    }

    fn summary(&self) -> Value {
        json!({
            "task_id": self.task_id,
            "state": self.state,
            "tool": self.tool,
            "action": self.action,
            "created_at": self.created_at,
            "started_at": self.started_at,
            "ended_at": self.ended_at,
        })
    }

    fn snapshot(&self) -> Value {
        let mut snapshot = self.summary();
        snapshot["cancel_requested"] = json!(self.cancel_requested);
        snapshot["execution_class"] = json!("magisk");
        snapshot["result"] = json!(self.result);
        snapshot["error"] = json!(self.error);
        if self.state == TaskState::Running
            && self.tool == MotherTool::Command
            && let Some(control) = &self.control
        {
            let tails = lock(&control.tail);
            let text = |tail: &VecDeque<u8>| {
                String::from_utf8_lossy(&tail.iter().copied().collect::<Vec<_>>()).into_owned()
            };
            snapshot["command_output"] =
                json!({"stdout": text(&tails[0]), "stderr": text(&tails[1])});
        }
        strip_nulls(snapshot)
    }
}

fn strip_nulls(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, field| !field.is_null());
    }
    value
}

pub(crate) struct Tasks {
    path: PathBuf,
    table: Mutex<BTreeMap<String, Task>>,
    settled: Condvar,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Tasks {
    /// The table in `base`, with every task the previous daemon left unfinished interrupted and
    /// whatever its command left running stopped.
    pub(crate) fn open(base: &Path, changed: Box<dyn Fn() + Send + Sync>) -> Result<Self, ToolError> {
        let path = base.join(super::TASKS_FILE);
        let mut table: BTreeMap<String, Task> = super::read_state(&path)?.unwrap_or_default();
        let now = timestamp(SystemTime::now());
        for task in table.values_mut().filter(|task| !task.terminal()) {
            if let Some((group, ticks)) = task.group
                && crate::platform::guard::start_ticks(group) == Some(ticks)
            {
                // SAFETY: the recorded leader is still the process the command started.
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            task.state = TaskState::Interrupted;
            task.ended_at = Some(now.clone());
            task.error = Some(public_error(
                &ToolError::new(ErrorCode::IoError, "the daemon ended while the task ran"),
                &task.operation(),
            ));
        }
        let tasks = Self {
            path,
            table: Mutex::new(table),
            settled: Condvar::new(),
            changed,
        };
        tasks.record(&mut lock(&tasks.table));
        Ok(tasks)
    }

    /// Starts `work` as a new task on a thread of its own; its id.
    pub(crate) fn start(
        self: &Arc<Self>,
        tool: MotherTool,
        action: &str,
        work: impl FnOnce(&str, &Arc<Control>, &dyn Fn(i32, u64)) -> Result<Value, ToolError>
        + Send
        + 'static,
    ) -> Result<String, ToolError> {
        let task_id = uuid::Uuid::new_v4().hyphenated().to_string();
        self.start_as(task_id.clone(), tool, action, work)?;
        Ok(task_id)
    }

    /// Starts `work` as the task `task_id`, which its caller made, once the task is written.
    pub(crate) fn start_as(
        self: &Arc<Self>,
        task_id: String,
        tool: MotherTool,
        action: &str,
        work: impl FnOnce(&str, &Arc<Control>, &dyn Fn(i32, u64)) -> Result<Value, ToolError>
        + Send
        + 'static,
    ) -> Result<(), ToolError> {
        let now = timestamp(SystemTime::now());
        let control = Arc::new(Control::default());
        {
            let mut table = lock(&self.table);
            table.insert(
                task_id.clone(),
                Task {
                    task_id: task_id.clone(),
                    state: TaskState::Running,
                    tool,
                    action: action.to_owned(),
                    created_at: now.clone(),
                    started_at: Some(now),
                    ended_at: None,
                    cancel_requested: false,
                    result: None,
                    error: None,
                    group: None,
                    control: Some(Arc::clone(&control)),
                },
            );
            if let Err(error) = self.write(&mut table) {
                table.remove(&task_id);
                return Err(error);
            }
            (self.changed)();
        }
        let tasks = Arc::clone(self);
        let id = task_id.clone();
        std::thread::spawn(move || {
            let record_group = |group: i32, ticks: u64| {
                let mut table = lock(&tasks.table);
                if let Some(task) = table.get_mut(&id) {
                    task.group = Some((group, ticks));
                }
                tasks.record(&mut table);
            };
            let outcome = work(&id, &control, &record_group);
            let mut table = lock(&tasks.table);
            if let Some(task) = table.get_mut(&id) {
                let operation = task.operation();
                task.ended_at = Some(timestamp(SystemTime::now()));
                task.group = None;
                task.control = None;
                match outcome {
                    Ok(result) => {
                        task.state = TaskState::Completed;
                        task.result = Some(result);
                    }
                    Err(error) => {
                        task.state = if error.code == ErrorCode::Cancelled {
                            TaskState::Cancelled
                        } else {
                            TaskState::Failed
                        };
                        let mut error = public_error(&error, &operation);
                        if task.state == TaskState::Cancelled {
                            error.details = None;
                        }
                        task.error = Some(error);
                    }
                }
            }
            tasks.record(&mut table);
            tasks.settled.notify_all();
        });
        Ok(())
    }

    pub(crate) fn get(&self, task_id: &str) -> Option<Value> {
        lock(&self.table).get(task_id).map(Task::snapshot)
    }

    pub(crate) fn list(
        &self,
        states: Option<&[TaskState]>,
        limit: u32,
    ) -> Result<Value, ToolError> {
        if !(1..=500).contains(&limit) || states.is_some_and(|states| states.len() > 7) {
            return Err(ToolError::invalid("Task list input is out of bounds"));
        }
        let table = lock(&self.table);
        let mut tasks = table
            .values()
            .filter(|task| states.is_none_or(|states| states.contains(&task.state)))
            .collect::<Vec<_>>();
        tasks.sort_by(|left, right| {
            (&right.created_at, &right.task_id).cmp(&(&left.created_at, &left.task_id))
        });
        let tasks = tasks
            .into_iter()
            .take(limit as usize)
            .map(|task| strip_nulls(task.summary()))
            .collect::<Vec<_>>();
        Ok(json!({"tasks": tasks}))
    }

    /// Asks a running task to stop and waits for it to settle; a settled task is returned as is.
    pub(crate) fn cancel(&self, task_id: &str) -> Option<Value> {
        {
            let mut table = lock(&self.table);
            let task = table.get_mut(task_id)?;
            if task.terminal() || task.cancel_requested {
                return Some(task.snapshot());
            }
            task.cancel_requested = true;
            if let Some(control) = &task.control {
                control.cancel();
            }
            self.record(&mut table);
        }
        let deadline = Instant::now() + CANCEL_WAIT;
        loop {
            let snapshot = self.get(task_id)?;
            if lock(&self.table).get(task_id).is_none_or(Task::terminal)
                || Instant::now() >= deadline
            {
                return Some(snapshot);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Asks a running capture to end and keep what it captured.
    pub(crate) fn stop(&self, task_id: &str) {
        if let Some(control) = lock(&self.table)
            .get(task_id)
            .and_then(|task| task.control.as_ref())
        {
            control.stopping.store(true, Ordering::Release);
        }
    }

    /// Whether a task is running, which keeps the daemon awake.
    pub(crate) fn running(&self) -> bool {
        lock(&self.table).values().any(|task| !task.terminal())
    }

    pub(crate) fn cancel_all(&self) {
        for task in lock(&self.table).values_mut().filter(|task| !task.terminal()) {
            task.cancel_requested = true;
            if let Some(control) = &task.control {
                control.cancel();
            }
        }
    }

    pub(crate) fn wait_until_settled(&self) -> Result<(), ToolError> {
        let (table, _) = self.settled
            .wait_timeout_while(lock(&self.table), CANCEL_WAIT, |table| {
                table.values().any(|task| !task.terminal())
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if table.values().any(|task| !task.terminal()) {
            return Err(ToolError::new(ErrorCode::CancelFailed, "not all tasks stopped"));
        }
        Ok(())
    }

    /// Drops settled tasks past the retention, then writes the table.
    fn write(&self, table: &mut BTreeMap<String, Task>) -> Result<(), ToolError> {
        let now = SystemTime::now();
        let cutoff = timestamp(now.checked_sub(RETENTION).unwrap_or(SystemTime::UNIX_EPOCH));
        table.retain(|_, task| {
            !task.terminal()
                || task
                    .ended_at
                    .as_deref()
                    .is_some_and(|ended| ended >= cutoff.as_str())
        });
        let mut terminal = table
            .values()
            .filter(|task| task.terminal())
            .map(|task| {
                (
                    task.ended_at.clone().unwrap_or_default(),
                    task.task_id.clone(),
                )
            })
            .collect::<Vec<_>>();
        terminal.sort();
        for (_, id) in terminal
            .iter()
            .take(terminal.len().saturating_sub(MAX_TERMINAL))
        {
            table.remove(id);
        }
        let bytes = serde_json::to_vec(&*table)
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "cannot encode tasks"))?;
        crate::tools::write_atomically(&self.path, &bytes)
    }

    /// Writes what already happened, which memory keeps either way: a failed write is logged
    /// and the next write of the whole table carries it.
    fn record(&self, table: &mut BTreeMap<String, Task>) {
        if let Err(error) = self.write(table) {
            eprintln!("harnessgeekd: cannot write tasks: {}", error.reason);
        }
        (self.changed)();
    }
}

impl Task {
    fn operation(&self) -> String {
        format!(
            "{}.{}",
            serde_json::to_value(self.tool)
                .ok()
                .and_then(|tool| tool.as_str().map(str::to_owned))
                .unwrap_or_default(),
            self.action
        )
    }
}

pub(crate) fn public_error(error: &ToolError, operation: &str) -> PublicError {
    super::public_error(error, operation)
}

pub(crate) fn timestamp(time: SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(time).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn a_task_that_cannot_be_written_does_not_start() {
        let base = std::env::temp_dir().join(format!("hg-tasks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let tasks = Arc::new(Tasks::open(&base, Box::new(|| {})).unwrap());
        // A rename onto a directory that is not empty fails, even as root.
        let file = base.join(super::super::TASKS_FILE);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("blocked")).unwrap();
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        let error = tasks
            .start(MotherTool::Command, "run", move |_, _, _| {
                flag.store(true, Ordering::SeqCst);
                Ok(json!({}))
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert!(lock(&tasks.table).is_empty());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!ran.load(Ordering::SeqCst));
        std::fs::remove_dir_all(base).unwrap();
    }
}
