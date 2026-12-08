//! Tool calls, run directly on this root host (architecture.md §13). A tool not served here yet
//! still goes through the Runtime.

mod android;
pub(crate) mod artifacts;
pub(crate) mod automation;
mod capture;
mod command;
mod filesystem;
mod network;
pub(crate) mod tasks;
mod visual;

use crate::android::HelperPort;
use contract::{
    CommandCall, ErrorCode, ErrorDetailValue, FilesystemCall, NetworkCall, NetworkCaptureInput,
    NetworkPacketInput, PublicError, PublicPayload, PublicResponse, RequestId, TaskControlCall,
    VisualCall,
};
use domain::DomainError;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// The largest frame on the link to the App.
pub(crate) const FRAME_LIMIT: usize = 262_144;

pub(crate) struct Tools {
    base: std::path::PathBuf,
    helper: HelperPort,
    /// The jar whose hierarchy child reads the screen.
    framework_jar: std::path::PathBuf,
    screen: visual::Screen,
    own_package: &'static str,
    notifications: android::Notifications,
    tasks: std::sync::Arc<tasks::Tasks>,
    /// Set once a command's cleanup could not be verified: no further command starts.
    unclean: std::sync::atomic::AtomicBool,
    pub(crate) automations: automation::Automations,
    hooks: Hooks,
}

/// Starts an agent run with a prompt.
type StartAgent = dyn Fn(&str, &str) -> Result<(), DomainError> + Send + Sync;
/// Takes the screen from the agent for at most the given time unless the check says the run was
/// cancelled; the screen is the caller's while the returned value lives.
type AcquireScreen = dyn Fn(Duration, &(dyn Fn() -> bool + Sync)) -> Result<Box<dyn Send>, DomainError>
    + Send
    + Sync;

/// What automation runs reach outside the tools.
pub(crate) struct Hooks {
    pub start_agent: Box<StartAgent>,
    pub acquire_screen: Box<AcquireScreen>,
}

impl Tools {
    pub(crate) fn new(
        base: std::path::PathBuf,
        helper: HelperPort,
        framework_jar: std::path::PathBuf,
        own_package: &'static str,
        changed: Box<dyn Fn() + Send + Sync>,
        hooks: Hooks,
    ) -> Self {
        Self {
            tasks: std::sync::Arc::new(tasks::Tasks::open(&base, changed)),
            unclean: std::sync::atomic::AtomicBool::new(false),
            automations: automation::Automations::open(&base),
            hooks,
            base,
            framework_jar,
            screen: visual::Screen::default(),
            helper,
            own_package,
            notifications: android::Notifications::default(),
        }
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

    /// The response to one decoded request, or `None` for a tool the Runtime still serves.
    pub(crate) fn call(
        self: &std::sync::Arc<Self>,
        request_id: RequestId,
        operation: &str,
        payload: &PublicPayload,
    ) -> Option<PublicResponse<Value>> {
        let result = match payload {
            PublicPayload::Android { call } => android::call(self, call),
            PublicPayload::Automation { call } => self.automations.call(call.clone()),
            PublicPayload::Command {
                call: CommandCall::Run(input),
            } => command::run(self, input.clone()),
            PublicPayload::TaskControl { call } => match call {
                TaskControlCall::List(input) => {
                    self.tasks.list(input.states.as_deref(), input.limit)
                }
                TaskControlCall::Get(input) => Ok(self.tasks.get(input.task_id.as_str())?),
                TaskControlCall::Cancel(input) => Ok(self.tasks.cancel(input.task_id.as_str())?),
            },
            PublicPayload::Filesystem { call } => match call.clone() {
                FilesystemCall::Inspect(input) => filesystem::inspect(input),
                FilesystemCall::Read(input) => filesystem::read(self, input),
                FilesystemCall::Write(input) => filesystem::write(input),
                FilesystemCall::Manage(input) => filesystem::manage(input),
                FilesystemCall::Download(input) => Ok(filesystem::download(self, input)),
                FilesystemCall::Archive(_) => return None,
            },
            PublicPayload::Network { call } => match call {
                NetworkCall::Inspect(input) => {
                    network::inspect(self, input.scope, input.max_entries)
                }
                NetworkCall::Diagnose(input) => network::diagnose(self, input),
                NetworkCall::Packet(NetworkPacketInput::Decode { source }) => {
                    network::decode(self, source)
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
                    interface.clone(),
                    filter.clone(),
                    capture::Limits {
                        max_packets: *max_packets,
                        max_bytes: *max_bytes,
                        max_duration_ms: *max_duration_ms,
                    },
                    persist_to.clone(),
                ),
                NetworkCall::Capture(NetworkCaptureInput::Stop { capture_id }) => {
                    capture::stop(self, capture_id.as_str())
                }
                NetworkCall::Capture(NetworkCaptureInput::Read {
                    file,
                    offset_packet,
                    max_packets,
                    include_payload,
                }) => capture::read(file, *offset_packet, *max_packets, *include_payload),
                NetworkCall::Packet(NetworkPacketInput::Build {
                    ethernet,
                    network,
                    transport,
                    payload_base64,
                }) => network::build(
                    self,
                    ethernet.as_ref(),
                    network,
                    transport,
                    payload_base64.as_deref(),
                ),
                NetworkCall::Packet(NetworkPacketInput::Inject {
                    interface,
                    packet,
                    count,
                    interval_ms,
                }) => network::inject(self, interface, packet, *count, *interval_ms),
            },
            PublicPayload::Visual { call } => match call {
                VisualCall::Observe(input) => visual::observe(self, input),
                VisualCall::View(input) => visual::view(self, input),
                VisualCall::Interact(input) => visual::interact(self, input),
                VisualCall::Lease(_) => return None,
            },
            _ => return None,
        };
        Some(match result {
            Ok(result) => PublicResponse::success(request_id, result),
            Err(error) => PublicResponse::error(Some(request_id), public_error(&error, operation)),
        })
    }
}

pub(crate) fn public_error(error: &DomainError, operation: &str) -> PublicError {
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
pub(crate) struct Ran {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs one fixed system program as root. A program that runs past `timeout` is killed; output
/// past `limit` bytes is a failure rather than a cut. Standard output goes to `into` when given.
pub(crate) fn spawn(
    program: &str,
    arguments: &[&str],
    timeout: Duration,
    limit: u64,
    into: Option<&std::fs::File>,
) -> Result<Ran, DomainError> {
    let failed = |reason| DomainError::new(ErrorCode::IoError, reason);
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
            DomainError::os(ErrorCode::IoError, "cannot start a system program", &error)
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
            return Err(DomainError::new(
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
        return Err(DomainError::new(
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
fn run(
    program: &str,
    arguments: &[&str],
    timeout: Duration,
    limit: u64,
) -> Result<Vec<u8>, DomainError> {
    let ran = spawn(program, arguments, timeout, limit, None)?;
    if !ran.status.success() {
        let mut error = DomainError::new(ErrorCode::IoError, "a system program failed");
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
fn without_nulls(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, field| !field.is_null());
    }
    value
}

/// Writes `bytes` to `path` through a synced sibling renamed over it, creating its directory.
pub(crate) fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> Result<(), DomainError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let failed = |error| DomainError::os(ErrorCode::IoError, "cannot write a daemon file", &error);
    let directory = path.parent().ok_or_else(|| {
        DomainError::new(ErrorCode::InternalError, "a daemon file has no directory")
    })?;
    std::fs::create_dir_all(directory).map_err(failed)?;
    let temporary = directory.join(format!(
        ".{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&temporary, path))
        .and_then(|()| std::fs::File::open(directory)?.sync_all());
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(failed(error));
    }
    Ok(())
}
