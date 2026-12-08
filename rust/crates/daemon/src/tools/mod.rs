//! Tool calls, run directly on this root host (architecture.md §13). A tool not served here yet
//! still goes through the Runtime.

mod android;

use crate::android::HelperPort;
use contract::{
    ErrorCode, ErrorDetailValue, PublicError, PublicPayload, PublicResponse, RequestId,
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

pub(crate) struct Tools {
    helper: HelperPort,
    own_package: &'static str,
    notifications: android::Notifications,
}

impl Tools {
    pub(crate) fn new(helper: HelperPort, own_package: &'static str) -> Self {
        Self {
            helper,
            own_package,
            notifications: android::Notifications::default(),
        }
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
        retryable: false,
        message: None,
        capability: None,
        details: Some(details),
    }
}

/// Runs one fixed system program as root and returns its standard output. A program that runs past
/// `timeout` is killed; output past `limit` bytes is a failure rather than a cut.
fn run(
    program: &str,
    arguments: &[&str],
    timeout: Duration,
    limit: u64,
) -> Result<Vec<u8>, DomainError> {
    let failed = |reason| DomainError::new(ErrorCode::IoError, reason);
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            DomainError::os(ErrorCode::IoError, "cannot start a system program", &error)
        })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(failed("a system program has no output pipe"));
    };
    let capture = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            (&mut pipe)
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        })
    };
    let stdout = capture(Box::new(stdout));
    let stderr = capture(Box::new(stderr));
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
    let stdout = stdout
        .join()
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| failed("cannot read a system program's output"))?;
    let stderr = stderr.join().ok().and_then(Result::ok).unwrap_or_default();
    if stdout.len() as u64 > limit {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "a system program's output exceeds its bound",
        ));
    }
    if !status.success() {
        let mut error = failed("a system program failed");
        let said = String::from_utf8_lossy(&stderr)
            .trim()
            .chars()
            .take(512)
            .collect::<String>();
        error.peer_reason = Some(if said.is_empty() {
            format!("{program}: {status}")
        } else {
            said
        });
        return Err(error);
    }
    Ok(stdout)
}
