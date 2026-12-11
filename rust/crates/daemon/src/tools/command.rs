//! `command.run`: `/system/bin/sh -c <command>` as root under `harnessgeekd guard`, which keeps the
//! command and everything it starts in one process group and stops that group when the command
//! ends, times out or is cancelled.

use super::{Tools, tasks::Control};
use crate::tools::command_types::{CommandRunInput, RunAs};
use crate::tools::error::ErrorCode;
use crate::tools::task_types::MotherTool;
use crate::tools::error::ToolError;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

const MAX_COMMAND_BYTES: usize = 32_768;
const MAX_CWD_BYTES: usize = 4_096;
const MAX_STDIN_BYTES: usize = 65_536;
const INLINE_LIMIT_BYTES: usize = 65_536;
/// How long the guard may take to stop the group after it was signalled.
const GUARD_SETTLE: Duration = Duration::from_secs(6);
/// The module ships no command-line tools: commands see the system's own (architecture.md §8).
const PATH: &str = "/system/bin:/system/xbin:/vendor/bin:/product/bin:/system_ext/bin:/odm/bin";

pub(super) fn run(tools: &Arc<Tools>, input: CommandRunInput) -> Result<Value, ToolError> {
    validate(&input)?;
    if input.as_task {
        let runner = Arc::clone(tools);
        let task_id = tools
            .tasks
            .start(MotherTool::Command, "run", move |_, control, group| {
                execute(&runner, &input, Some(control), group)
            });
        return Ok(json!({"task_id": task_id}));
    }
    execute(tools, &input, None, &|_, _| {})
}

fn validate(input: &CommandRunInput) -> Result<(), ToolError> {
    if input.command.is_empty()
        || input.command.len() > MAX_COMMAND_BYTES
        || input.command.contains('\0')
    {
        return Err(ToolError::invalid("command.run command is out of bounds"));
    }
    if let Some(cwd) = &input.cwd
        && (!cwd.starts_with('/') || cwd.len() > MAX_CWD_BYTES || cwd.contains('\0'))
    {
        return Err(ToolError::invalid("command.run cwd is out of bounds"));
    }
    if input
        .stdin
        .as_ref()
        .is_some_and(|stdin| stdin.len() > MAX_STDIN_BYTES)
    {
        return Err(ToolError::invalid("command.run stdin is out of bounds"));
    }
    if !(1_024..=1_048_576).contains(&input.max_output_bytes) {
        return Err(ToolError::invalid(
            "command.run max_output_bytes is out of bounds",
        ));
    }
    let timeout_max = if input.run_as == RunAs::Root {
        3_600_000
    } else {
        150_000
    };
    if !(1_000..=timeout_max).contains(&input.timeout_ms) {
        return Err(ToolError::invalid(
            "command.run timeout_ms is out of bounds",
        ));
    }
    if input.run_as != RunAs::Root {
        return Err(ToolError::new(
            ErrorCode::RunAsUnavailable,
            "only the root identity is available on the root host",
        ));
    }
    Ok(())
}

/// One stream's retained prefix and whether more was read and dropped.
#[derive(Default)]
struct Stream {
    bytes: Vec<u8>,
    truncated: bool,
}

fn execute(
    tools: &Tools,
    input: &CommandRunInput,
    control: Option<&Arc<Control>>,
    record_group: &dyn Fn(i32, u64),
) -> Result<Value, ToolError> {
    if tools.unclean.load(Ordering::Acquire) {
        return Err(ToolError::new(
            ErrorCode::ResourceLimit,
            "an earlier command's cleanup was not verified; restart the daemon",
        ));
    }
    if let Some(cwd) = &input.cwd {
        crate::validate_working_directory(Path::new(cwd))?;
    }
    let started = Instant::now();
    let failed = |reason| ToolError::new(ErrorCode::ExecutionFailed, reason);
    let (status_read, status_write) = pipe()?;
    let (lifetime_read, lifetime_write) = pipe()?;
    let mut command = Command::new(
        std::env::current_exe().map_err(|_| failed("cannot find the daemon executable"))?,
    );
    command
        .arg("guard")
        .arg(status_write.as_raw_fd().to_string())
        .arg(lifetime_read.as_raw_fd().to_string())
        .args(["--", "/system/bin/sh", "-c", &input.command])
        .stdin(if input.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PATH", PATH)
        .current_dir(input.cwd.as_deref().unwrap_or("/"));
    let inherited = [status_write.as_raw_fd(), lifetime_read.as_raw_fd()];
    // SAFETY: fcntl and sigprocmask only, between fork and exec.
    unsafe {
        command.pre_exec(move || {
            for fd in inherited {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            // The guard takes its termination signals as requests, so they wait until it is ready.
            let mut signals = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut signals);
            for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGALRM] {
                libc::sigaddset(&mut signals, signal);
            }
            libc::sigprocmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|error| {
        ToolError::os(
            ErrorCode::ExecutionFailed,
            "cannot launch the root execution guard",
            &error,
        )
    })?;
    drop(command);
    drop((status_write, lifetime_read));
    let writer = child
        .stdin
        .take()
        .zip(input.stdin.clone())
        .map(|(mut pipe, text)| {
            // A command that closes its input early is not a failure.
            thread::spawn(move || drop(pipe.write_all(text.as_bytes())))
        });
    let limit = input.max_output_bytes as usize;
    let drain = |pipe: Option<Box<dyn Read + Send>>, stderr: bool| {
        let control = control.cloned();
        thread::spawn(move || {
            let mut stream = Stream::default();
            let Some(mut pipe) = pipe else {
                return stream;
            };
            let mut buffer = [0_u8; 16_384];
            while let Ok(count) = pipe.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                if let Some(control) = &control {
                    control.record(stderr, &buffer[..count]);
                }
                let take = limit.saturating_sub(stream.bytes.len()).min(count);
                stream.bytes.extend_from_slice(&buffer[..take]);
                stream.truncated |= take < count;
            }
            stream
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
        false,
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
        true,
    );
    let mut status = BufReader::new(status_read);
    let mut started_line = String::new();
    if status.read_line(&mut started_line).is_ok()
        && let ["started", group, ticks] = started_line.split_whitespace().collect::<Vec<_>>()[..]
        && let (Ok(group), Ok(ticks)) = (group.parse(), ticks.parse())
    {
        record_group(group, ticks);
    }
    let verified_exit = reap(&mut child, input.timeout_ms, control, &tools.resetting);
    let mut status_lines = String::new();
    let _ = status.read_line(&mut status_lines);
    drop(lifetime_write);
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let (stdout, stderr) = (
        stdout.join().unwrap_or_default(),
        stderr.join().unwrap_or_default(),
    );
    let duration_ms = started.elapsed().as_millis() as u64;
    let (cause, code) = status_lines.trim().split_once(' ').unwrap_or_default();
    if !verified_exit || cause.is_empty() {
        tools.unclean.store(true, Ordering::Release);
        return Err(ToolError::new(
            ErrorCode::IoError,
            "command process cleanup is unverified",
        ));
    }
    let (state, failure_code, exit_code) = match cause {
        "cancelled" => {
            return Err(ToolError::new(
                ErrorCode::Cancelled,
                "the command was cancelled",
            ));
        }
        "owner_lost" => {
            return Err(ToolError::new(
                ErrorCode::IoError,
                "command process lost its owner before verified cleanup",
            ));
        }
        "timeout" => ("failed", Some("TIMEOUT"), None),
        _ => match code.parse::<i32>().ok() {
            Some(0) => ("completed", None, Some(0)),
            exit => ("failed", Some("EXECUTION_FAILED"), exit),
        },
    };
    let mut result = json!({
        "state": state,
        "failure_code": failure_code,
        "exit_code": exit_code,
        "requested_run_as": "root",
        "actual_run_as": "root",
        "execution_class": "magisk",
        "duration_ms": duration_ms,
        "stdout_truncated": stdout.truncated,
        "stderr_truncated": stderr.truncated,
    });
    // A stream too long for the frame keeps its head and tail inline, all of it in a file.
    let id = uuid::Uuid::new_v4().hyphenated().to_string();
    let budget = (super::FRAME_LIMIT - 1_024)
        .saturating_sub(serde_json::to_vec(&result).map_or(0, |bytes| bytes.len()) + 2 * 128)
        / 2;
    for (name, stream) in [("stdout", &stdout), ("stderr", &stderr)] {
        let (preview, spill) = preview(&stream.bytes, budget);
        result[name] = json!(preview);
        if spill {
            let path = super::artifacts::outputs(&tools.base).join(format!("{id}.{name}"));
            super::write_atomically(&path, &stream.bytes)?;
            result[format!("{name}_path")] = json!(path.to_string_lossy());
        }
    }
    Ok(super::without_nulls(result))
}

/// Waits for the guard, signalling it at the deadline (SIGALRM) or on cancellation (SIGTERM);
/// false when the guard itself had to be killed, which leaves the group's end unproven.
fn reap(
    child: &mut Child,
    timeout_ms: u64,
    control: Option<&Arc<Control>>,
    resetting: &std::sync::atomic::AtomicBool,
) -> bool {
    let pid = child.id() as i32;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut signalled: Option<Instant> = None;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {}
            Err(_) => return false,
        }
        let now = Instant::now();
        if signalled.is_none() {
            let cancelled = resetting.load(Ordering::Acquire)
                || control.is_some_and(|control| control.cancelled());
            if cancelled || now >= deadline {
                // SAFETY: signals the guard this function started.
                unsafe {
                    libc::kill(
                        pid,
                        if cancelled {
                            libc::SIGTERM
                        } else {
                            libc::SIGALRM
                        },
                    )
                };
                signalled = Some(now);
            }
        }
        if signalled.is_some_and(|at| now.duration_since(at) >= GUARD_SETTLE) {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// The stream as inline text and whether the full bytes need a file: when they are not UTF-8 or
/// longer than the inline limit, which keeps the first and last part inline.
fn preview(bytes: &[u8], budget: usize) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    if super::json_prefix(&text, INLINE_LIMIT_BYTES, budget).len() == text.len() {
        return (text.into_owned(), std::str::from_utf8(bytes).is_err());
    }
    const GAP: &str = "\n...\n";
    let half = INLINE_LIMIT_BYTES / 2;
    let half_budget = budget.saturating_sub(GAP.len() + 2) / 2;
    let head = super::json_prefix(&text, half, half_budget);
    let rest = &text[head.len()..];
    let tail_start = rest.len()
        - super::json_prefix(&rest.chars().rev().collect::<String>(), half, half_budget).len();
    let tail_start = (tail_start..=rest.len())
        .find(|at| rest.is_char_boundary(*at))
        .unwrap_or(rest.len());
    (format!("{head}{GAP}{}", &rest[tail_start..]), true)
}

fn pipe() -> Result<(File, File), ToolError> {
    let mut ends = [0_i32; 2];
    // SAFETY: pipe2 fills both descriptors, which are then owned here.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(ToolError::os(
            ErrorCode::ExecutionFailed,
            "cannot create root command pipe",
            &std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: as above.
    Ok(unsafe { (File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1])) })
}
