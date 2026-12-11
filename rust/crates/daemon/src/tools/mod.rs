//! Tool calls, run directly on this root host (architecture.md §13).

#[cfg(unix)]
mod android;
#[cfg(unix)]
pub(crate) mod artifacts;
#[cfg(unix)]
pub(crate) mod automation;
#[cfg(unix)]
mod capture;
#[cfg(unix)]
mod command;
#[cfg(unix)]
pub(crate) mod context;
#[cfg(unix)]
mod filesystem;
#[cfg(unix)]
mod network;
#[cfg(unix)]
pub(crate) mod tasks;
#[cfg(unix)]
pub(crate) mod visual;

pub mod error;
pub mod payload;
pub mod schema;
#[path = "android/types.rs"]
pub mod android_types;
#[path = "automation/types.rs"]
pub mod automation_types;
#[path = "command/types.rs"]
pub mod command_types;
#[path = "context/types.rs"]
pub mod context_types;
#[path = "filesystem/types.rs"]
pub mod filesystem_types;
#[path = "network/types.rs"]
pub mod network_types;
#[path = "tasks/types.rs"]
pub mod task_types;
#[path = "visual/types.rs"]
pub mod visual_types;

#[cfg(unix)]
use crate::android::HelperPort;
#[cfg(unix)]
use self::{
    command_types::CommandCall,
    context_types::{ContextCall, ContextStatus},
    error::{ErrorCode, ErrorDetailValue, PublicError},
    filesystem_types::FilesystemCall,
    network_types::{NetworkCall, NetworkCaptureInput, NetworkPacketInput},
    payload::PublicPayload,
    schema::decode_tool_call,
    task_types::TaskControlCall,
    visual_types::VisualCall,
};
#[cfg(unix)]
use crate::tools::error::ToolError;
#[cfg(unix)]
use serde_json::Value;
#[cfg(unix)]
use std::{
    collections::BTreeMap,
    io::Read,
    process::{Command, Stdio},
    thread,
    sync::{RwLock, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

/// Maximum bytes in one public tool request or result.
pub const FRAME_LIMIT: usize = 262_144;

/// Encoded bytes in a v1 request besides the tool and action names and the input value.
/// Tool and action names are ASCII identifiers.
pub const PUBLIC_REQUEST_OVERHEAD: usize = 117;

#[cfg(unix)]
const TASKS_FILE: &str = "tasks.json";
#[cfg(unix)]
const AUTOMATIONS_FILE: &str = "automations.json";
#[cfg(unix)]
pub(crate) const STATE_CORRUPT: &str = "backend data is corrupt";

#[cfg(unix)]
pub(crate) struct Tools {
    base: std::path::PathBuf,
    helper: HelperPort,
    /// The jar whose hierarchy child reads the screen.
    framework_jar: std::path::PathBuf,
    pub(crate) screen: visual::Screen,
    sdk_int: u32,
    notifications: android::Notifications,
    tasks: std::sync::Arc<tasks::Tasks>,
    resetting: AtomicBool,
    calls: RwLock<()>,
    /// Set once a command's cleanup could not be verified: no further command starts.
    unclean: std::sync::atomic::AtomicBool,
    pub(crate) automations: automation::Automations,
    start_agent: Box<StartAgent>,
}

/// Starts an agent run with a prompt, for an automation's agent step.
#[cfg(unix)]
pub(crate) type StartAgent = dyn Fn(&str, &str) -> Result<(), ToolError> + Send + Sync;

#[cfg(unix)]
impl Tools {
    pub(crate) fn new(
        base: std::path::PathBuf,
        helper: HelperPort,
        framework_jar: std::path::PathBuf,
        sdk_int: u32,
        changed: Box<dyn Fn() + Send + Sync>,
        start_agent: Box<StartAgent>,
        reactor: tokio::runtime::Handle,
    ) -> Result<Self, ToolError> {
        let tasks = tasks::Tasks::open(&base, changed)?;
        let automations = automation::Automations::open(&base, reactor)?;
        Ok(Self {
            tasks: std::sync::Arc::new(tasks),
            resetting: AtomicBool::new(false),
            calls: RwLock::new(()),
            unclean: AtomicBool::new(false),
            automations,
            start_agent,
            base,
            framework_jar,
            screen: visual::Screen::default(),
            helper,
            sdk_int,
            notifications: android::Notifications::default(),
        })
    }

    pub(crate) fn base(&self) -> &std::path::Path {
        &self.base
    }

    /// Why this keeps the daemon awake: a task is running or a run was asked for.
    pub(crate) fn activity(&self) -> Vec<&'static str> {
        [
            self.tasks.running().then_some("runtime_tasks"),
            self.automations
                .run_requested()
                .then_some("runtime_manual_automation"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub(crate) fn close_if_idle(&self, confirm: impl FnOnce() -> bool) -> Option<bool> {
        self.automations.close_if_idle(|| !self.tasks.running() && confirm())
    }

    pub(crate) fn status(&self) -> ContextStatus {
        context::status(self.sdk_int, self.automations.host_generation())
    }

    pub(crate) fn call(
        self: &std::sync::Arc<Self>,
        tool: &str,
        action: &str,
        input: Value,
    ) -> Result<Value, PublicError> {
        let unavailable = || PublicError::new(ErrorCode::HostTransitionPending, format!("{tool}.{action}"));
        if self.resetting.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let _active = self.calls.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.resetting.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        self.dispatch(decode_tool_call(tool, action, input)?)
            .map_err(|error| public_error(&error, &format!("{tool}.{action}")))
    }

    fn dispatch(self: &std::sync::Arc<Self>, payload: PublicPayload) -> Result<Value, ToolError> {
        let task_not_found = || ToolError::new(ErrorCode::NotFound, "Task not found");
        match payload {
            PublicPayload::Context {
                call: ContextCall::Status(_),
            } => Ok(serde_json::json!(self.status())),
            PublicPayload::Android { call } => android::call(self, &call),
            PublicPayload::Automation { call } => self.automations.call(call),
            PublicPayload::Command {
                call: CommandCall::Run(input),
            } => command::run(self, input),
            PublicPayload::TaskControl { call } => match call {
                TaskControlCall::List(input) => {
                    self.tasks.list(input.states.as_deref(), input.limit)
                }
                TaskControlCall::Get(input) => self.tasks.get(input.task_id.as_str()).ok_or_else(task_not_found),
                TaskControlCall::Cancel(input) => self.tasks.cancel(input.task_id.as_str()).ok_or_else(task_not_found),
            },
            PublicPayload::Filesystem { call } => match call {
                FilesystemCall::Inspect(input) => filesystem::inspect(input),
                FilesystemCall::Read(input) => filesystem::read(self, input),
                FilesystemCall::Write(input) => filesystem::write(input),
                FilesystemCall::Manage(input) => filesystem::manage(input),
                FilesystemCall::Download(input) => Ok(filesystem::download(self, input)),
            },
            PublicPayload::Network { call } => match call {
                NetworkCall::Inspect(input) => {
                    network::inspect(self, input.scope, input.max_entries)
                }
                NetworkCall::Diagnose(input) => network::diagnose(self, &input),
                NetworkCall::Packet(NetworkPacketInput::Decode { source }) => {
                    network::decode(self, &source)
                }
                NetworkCall::Capture(NetworkCaptureInput::Start {
                    interface,
                    filter,
                    max_packets,
                    max_bytes,
                    max_duration_ms,
                    persist_to,
                }) => capture::start(
                    self,
                    interface,
                    filter,
                    capture::Limits {
                        max_packets,
                        max_bytes,
                        max_duration_ms,
                    },
                    persist_to,
                ),
                NetworkCall::Capture(NetworkCaptureInput::Stop { capture_id }) => {
                    capture::stop(self, capture_id.as_str())
                }
                NetworkCall::Capture(NetworkCaptureInput::Read {
                    file,
                    offset_packet,
                    max_packets,
                    include_payload,
                }) => capture::read(&file, offset_packet, max_packets, include_payload),
                NetworkCall::Packet(NetworkPacketInput::Build {
                    ethernet,
                    network,
                    transport,
                    payload_base64,
                }) => network::build(
                    self,
                    ethernet.as_ref(),
                    &network,
                    &transport,
                    payload_base64.as_deref(),
                ),
                NetworkCall::Packet(NetworkPacketInput::Inject {
                    interface,
                    packet,
                    count,
                    interval_ms,
                }) => network::inject(self, &interface, &packet, count, interval_ms),
            },
            PublicPayload::Visual { call } => match call {
                VisualCall::Observe(input) => visual::observe(self, &input),
                VisualCall::View(input) => visual::view(self, &input),
                VisualCall::Interact(input) => visual::interact(self, &input),
            },
        }
    }

    /// Stops admission and drains existing calls before the host discards this store.
    pub(crate) fn stop_for_reset(&self) -> Result<(), ToolError> {
        self.resetting.store(true, Ordering::Release);
        self.automations.set_closing(true);
        self.tasks.cancel_all();
        drop(self.calls.write().unwrap_or_else(std::sync::PoisonError::into_inner));
        self.tasks.cancel_all();
        let stopped = self.tasks.wait_until_settled().and_then(|()| {
            if self.unclean.load(Ordering::Acquire) {
                return Err(ToolError::new(ErrorCode::CancelFailed, "command process cleanup is unverified"));
            }
            Ok(())
        });
        if stopped.is_err() {
            self.automations.set_closing(false);
            self.resetting.store(false, Ordering::Release);
        }
        stopped
    }
}

#[cfg(unix)]
fn read_state<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<Option<T>, ToolError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| ToolError {
                peer_reason: Some(format!("{}: {error}", path.display())),
                ..ToolError::new(ErrorCode::IoError, STATE_CORRUPT)
            }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ToolError::os(ErrorCode::IoError, "cannot read backend data", &error)),
    }
}

#[cfg(unix)]
pub(crate) fn clear_state(base: &std::path::Path) -> Result<(), ToolError> {
    let failed = |error| ToolError::os(ErrorCode::IoError, "cannot remove backend data", &error);
    for file in [TASKS_FILE, AUTOMATIONS_FILE] {
        remove_absent(std::fs::remove_file(base.join(file))).map_err(failed)?;
    }
    remove_absent(std::fs::remove_dir_all(base.join("tmp"))).map_err(failed)?;
    common::sync_directory(base).map_err(failed)
}

#[cfg(unix)]
fn remove_absent(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(unix)]
pub(crate) fn public_error(error: &ToolError, operation: &str) -> PublicError {
    let mut details = BTreeMap::from([(
        "reason".to_owned(),
        ErrorDetailValue::String(error.reason.to_owned()),
    )]);
    if let Some(peer_reason) = &error.peer_reason {
        details.insert(
            "peer_reason".to_owned(),
            ErrorDetailValue::String(peer_reason.clone()),
        );
    }
    if let Some(errno) = error.os_error {
        details.insert(
            "os_error".to_owned(),
            ErrorDetailValue::String(std::io::Error::from_raw_os_error(errno).to_string()),
        );
    }
    PublicError {
        code: error.code,
        operation: operation.to_owned(),
        // A stale reference is the one failure a fresh observation resolves.
        retryable: error.code == ErrorCode::StaleReference,
        message: None,
        capability: None,
        details: Some(details),
    }
}

/// What a system program left: its exit status, standard error and, unless it went to a file,
/// standard output.
#[cfg(unix)]
pub(crate) struct Ran {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs one fixed system program as root. A program that runs past `timeout` is killed; output
/// past `limit` bytes is a failure rather than a cut. Standard output goes to `into` when given.
#[cfg(unix)]
pub(crate) fn spawn(
    program: &str,
    arguments: &[&str],
    timeout: Duration,
    limit: u64,
    into: Option<&std::fs::File>,
) -> Result<Ran, ToolError> {
    let failed = |reason| ToolError::new(ErrorCode::IoError, reason);
    let stdout = match into {
        Some(file) => Stdio::from(
            file.try_clone()
                .map_err(|_| failed("cannot share an output file"))?,
        ),
        None => Stdio::piped(),
    };
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            ToolError::os(ErrorCode::IoError, "cannot start a system program", &error)
        })?;
    let capture = |pipe: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                (&mut pipe).take(limit + 1).read_to_end(&mut bytes)?;
            }
            Ok::<_, std::io::Error>(bytes)
        })
    };
    let stdout = capture(
        child
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let stderr = capture(
        child
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|_| failed("cannot wait for a system program"))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ToolError::new(
                ErrorCode::Timeout,
                "a system program did not finish in time",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    };
    let joined = |handle: thread::JoinHandle<std::io::Result<Vec<u8>>>| {
        handle
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| failed("cannot read a system program's output"))
    };
    let (stdout, stderr) = (joined(stdout)?, joined(stderr)?);
    let written = match into {
        Some(file) => file
            .metadata()
            .map_err(|_| failed("cannot read an output file"))?
            .len(),
        None => stdout.len() as u64,
    };
    if written > limit {
        return Err(ToolError::new(
            ErrorCode::ResourceLimit,
            "a system program's output exceeds its bound",
        ));
    }
    Ok(Ran {
        status,
        stdout,
        stderr,
    })
}

/// [spawn] for a program that must succeed; its standard output.
#[cfg(unix)]
fn run(
    program: &str,
    arguments: &[&str],
    timeout: Duration,
    limit: u64,
) -> Result<Vec<u8>, ToolError> {
    let ran = spawn(program, arguments, timeout, limit, None)?;
    if !ran.status.success() {
        let mut error = ToolError::new(ErrorCode::IoError, "a system program failed");
        let said = String::from_utf8_lossy(&ran.stderr)
            .trim()
            .chars()
            .take(512)
            .collect::<String>();
        error.peer_reason = Some(if said.is_empty() {
            format!("{program}: {}", ran.status)
        } else {
            said
        });
        return Err(error);
    }
    Ok(ran.stdout)
}

/// The longest prefix of `text` within `byte_limit` bytes whose JSON string form fits `budget`.
#[cfg(unix)]
pub(crate) fn json_prefix(text: &str, byte_limit: usize, budget: usize) -> &str {
    let mut used = 0;
    let mut end = 0;
    for ch in text.chars() {
        used += match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => ch.len_utf8(),
        };
        if used > budget || end + ch.len_utf8() > byte_limit {
            break;
        }
        end += ch.len_utf8();
    }
    &text[..end]
}

/// `value` without its null fields.
#[cfg(unix)]
fn without_nulls(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, field| !field.is_null());
    }
    value
}

/// Writes `bytes` to `path` through a synced sibling renamed over it, creating its directory.
#[cfg(unix)]
pub(crate) fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> Result<(), ToolError> {
    let failed = |error| ToolError::os(ErrorCode::IoError, "cannot write a daemon file", &error);
    let directory = path.parent().ok_or_else(|| {
        ToolError::new(ErrorCode::InternalError, "a daemon file has no directory")
    })?;
    std::fs::create_dir_all(directory).map_err(failed)?;
    common::atomic_write(path, bytes).map_err(failed)
}
