use crate::error::{ErrorCode, ToolError};
use std::{io::Read, process::{Command, Stdio}, thread, time::{Duration, Instant}};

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
pub(crate) fn run(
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
