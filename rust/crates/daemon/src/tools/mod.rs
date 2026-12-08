//! Tool calls, run directly on this root host (architecture.md §13). A tool not served here yet
//! still goes through the Runtime.

mod android;
pub(crate) mod artifacts;
mod filesystem;
mod network;
mod visual;

use crate::android::HelperPort;
use contract::{
    ErrorCode, ErrorDetailValue, FilesystemCall, NetworkCall, NetworkPacketInput,
    PacketDecodeSource, PublicError, PublicPayload, PublicResponse, RequestId, VisualCall,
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
}

impl Tools {
    pub(crate) fn new(
        base: std::path::PathBuf,
        helper: HelperPort,
        framework_jar: std::path::PathBuf,
        own_package: &'static str,
    ) -> Self {
        Self {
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

    /// The response to one decoded request, or `None` for a tool the Runtime still serves.
    pub(crate) fn call(
        &self,
        request_id: RequestId,
        operation: &str,
        payload: &PublicPayload,
    ) -> Option<PublicResponse<Value>> {
        let result = match payload {
            PublicPayload::Android { call } => android::call(self, call),
            PublicPayload::Filesystem { call } => match call.clone() {
                FilesystemCall::Inspect(input) => filesystem::inspect(input),
                FilesystemCall::Read(input) => filesystem::read(self, input),
                FilesystemCall::Write(input) => filesystem::write(input),
                FilesystemCall::Manage(input) => filesystem::manage(input),
                _ => return None,
            },
            PublicPayload::Network { call } => match call {
                NetworkCall::Inspect(input) => {
                    network::inspect(self, input.scope, input.max_entries)
                }
                NetworkCall::Diagnose(input) => network::diagnose(self, input),
                NetworkCall::Packet(NetworkPacketInput::Decode { source })
                    if !matches!(source, PacketDecodeSource::Capture { .. }) =>
                {
                    network::decode(self, source)
                }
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
                _ => return None,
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

fn public_error(error: &DomainError, operation: &str) -> PublicError {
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
