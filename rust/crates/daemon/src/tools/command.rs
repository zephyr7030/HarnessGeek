//! `command.run`: `/system/bin/sh -c <command>` as root under `harnessgeekd guard`, which keeps the
//! command and everything it starts in one process group and stops that group when the command
//! ends, times out or is cancelled.

use super::{Tools, tasks::Control};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::tools::command_types::{CommandRunInput, RunAs};
use crate::tools::task_types::MotherTool;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

const MAX_COMMAND_BYTES: usize = 32_768;
const MAX_CWD_BYTES: usize = 4_096;
const MAX_STDIN_BYTES: usize = 65_536;
const INLINE_LIMIT_BYTES: usize = 65_536;
/// How much of each stream its output file keeps (owner, 2026-12-14).
const OUTPUT_FILE_LIMIT: u64 = 64 << 20;
/// How long the guard may take to stop the group after it was signalled.
const GUARD_SETTLE: Duration = Duration::from_secs(6);
/// The module ships no command-line tools: commands see the system's own (architecture.md §8).
const PATH: &str = "/system/bin:/system/xbin:/vendor/bin:/product/bin:/system_ext/bin:/odm/bin";

pub(super) fn run(tools: &Arc<Tools>, input: CommandRunInput) -> Result<Value, ToolError> {
    validate(&input)?;
    if input.as_task {
        let runner = Arc::clone(tools);
        let task_id = tools.tasks.start(MotherTool::Command, "run", move |_, control, group| {
            execute(&runner, &input, Some(control), group)
        })?;
        return Ok(json!({"task_id": task_id}));
    }
    execute(tools, &input, None, &|_, _| {})
}

fn validate(input: &CommandRunInput) -> Result<(), ToolError> {
    if input.command.is_empty() || input.command.len() > MAX_COMMAND_BYTES || input.command.contains('\0') {
        return Err(ToolError::invalid("command.run command is out of bounds"));
    }
    if let Some(cwd) = &input.cwd
        && (!cwd.starts_with('/') || cwd.len() > MAX_CWD_BYTES || cwd.contains('\0'))
    {
        return Err(ToolError::invalid("command.run cwd is out of bounds"));
    }
    if input.stdin.as_ref().is_some_and(|stdin| stdin.len() > MAX_STDIN_BYTES) {
        return Err(ToolError::invalid("command.run stdin is out of bounds"));
    }
    let timeout_max = if input.run_as == RunAs::Root { 3_600_000 } else { 150_000 };
    if !(1_000..=timeout_max).contains(&input.timeout_ms) {
        return Err(ToolError::invalid("command.run timeout_ms is out of bounds"));
    }
    if input.run_as != RunAs::Root {
        return Err(ToolError::new(
            ErrorCode::RunAsUnavailable,
            "only the root identity is available on the root host",
        ));
    }
    Ok(())
}

/// One stream as it is read: its first and latest bytes in memory and, once it outgrows them,
/// all of it up to [OUTPUT_FILE_LIMIT] in a file, which is removed unless [Stream::keep] keeps it.
struct Stream {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
    path: PathBuf,
    file: Option<File>,
    /// Whether `path` was created and is still this stream's to remove.
    created: bool,
    failure: Option<std::io::Error>,
}

impl Stream {
    fn new(path: PathBuf) -> Self {
        Self { head: Vec::new(), tail: VecDeque::new(), total: 0, path, file: None, created: false, failure: None }
    }

    fn push(&mut self, bytes: &[u8]) {
        let into_head = INLINE_LIMIT_BYTES.saturating_sub(self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..into_head]);
        let rest = &bytes[into_head..];
        if !rest.is_empty() {
            if self.file.is_none() && self.failure.is_none() {
                match self.open() {
                    Ok(file) => self.file = Some(file),
                    Err(error) => self.failure = Some(error),
                }
            }
            self.tail.extend(rest);
            let over = self.tail.len().saturating_sub(INLINE_LIMIT_BYTES);
            self.tail.drain(..over);
            let room = OUTPUT_FILE_LIMIT.saturating_sub(self.total + into_head as u64);
            let kept = &rest[..rest.len().min(usize::try_from(room).unwrap_or(usize::MAX))];
            if let Some(file) = &mut self.file
                && let Err(error) = file.write_all(kept)
            {
                self.failure = Some(error);
                self.file = None;
            }
        }
        self.total += bytes.len() as u64;
    }

    /// The file, with the head already in it.
    fn open(&mut self) -> std::io::Result<File> {
        if let Some(directory) = self.path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&self.path)?;
        self.created = true;
        file.write_all(&self.head)?;
        Ok(file)
    }

    fn truncated(&self) -> bool {
        self.total > OUTPUT_FILE_LIMIT
    }

    /// The inline text, and the path of the file that holds the stream when the text does not.
    fn keep(mut self, budget: usize) -> Result<(String, Option<PathBuf>), ToolError> {
        let failed =
            |error: &std::io::Error| ToolError::os(ErrorCode::IoError, "cannot keep the command's output", error);
        if let Some(error) = &self.failure {
            return Err(failed(error));
        }
        let tail = self.file.is_some().then(|| self.tail.make_contiguous().to_vec());
        let (preview, spill) = preview(&self.head, tail.as_deref(), budget);
        if !spill {
            return Ok((preview, None));
        }
        let kept = self.path.with_extension("");
        match self.file.take() {
            Some(file) => {
                file.sync_all().and_then(|()| std::fs::rename(&self.path, &kept)).map_err(|error| failed(&error))?;
                self.created = false;
            }
            None => super::write_atomically(&kept, &self.head)?,
        }
        Ok((preview, Some(kept)))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if self.created {
            let _ = std::fs::remove_file(&self.path);
        }
    }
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
    let mut command = Command::new(std::env::current_exe().map_err(|_| failed("cannot find the daemon executable"))?);
    command
        .arg("guard")
        .arg(status_write.as_raw_fd().to_string())
        .arg(lifetime_read.as_raw_fd().to_string())
        .args(["--", "/system/bin/sh", "-c", &input.command])
        .stdin(if input.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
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
    let mut child = command
        .spawn()
        .map_err(|error| ToolError::os(ErrorCode::ExecutionFailed, "cannot launch the root execution guard", &error))?;
    drop(command);
    drop((status_write, lifetime_read));
    let writer = child.stdin.take().zip(input.stdin.clone()).map(|(mut pipe, text)| {
        // A command that closes its input early is not a failure.
        thread::spawn(move || drop(pipe.write_all(text.as_bytes())))
    });
    let id = uuid::Uuid::new_v4().hyphenated().to_string();
    let drain = |pipe: Option<Box<dyn Read + Send>>, stderr: bool| {
        let control = control.cloned();
        let path = super::artifacts::outputs(&tools.base)
            .join(format!("{id}.{}.tmp", if stderr { "stderr" } else { "stdout" }));
        thread::spawn(move || {
            let mut stream = Stream::new(path);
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
                stream.push(&buffer[..count]);
            }
            stream
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>), false);
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>), true);
    let mut status = BufReader::new(status_read);
    let mut started_line = String::new();
    let mut status_lines = String::new();
    if status.read_line(&mut started_line).is_ok() {
        let parts = started_line.split_whitespace().collect::<Vec<_>>();
        if let ["started", group, ticks] = parts[..]
            && let (Ok(group), Ok(ticks)) = (group.parse(), ticks.parse())
        {
            record_group(group, ticks);
        } else if matches!(parts.first().copied(), Some("spawn_failed")) {
            status_lines = started_line;
        }
    }
    let verified_exit = reap(&mut child, input.timeout_ms, control, &tools.resetting);
    if status_lines.is_empty() {
        let _ = status.read_line(&mut status_lines);
    }
    drop(lifetime_write);
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let joined = |stream: thread::JoinHandle<Stream>| {
        stream.join().map_err(|_| ToolError::new(ErrorCode::InternalError, "a command output reader failed"))
    };
    let (stdout, stderr) = (joined(stdout)?, joined(stderr)?);
    let duration_ms = started.elapsed().as_millis() as u64;
    let (cause, code) = status_lines.trim().split_once(' ').unwrap_or_default();
    if cause == "spawn_failed" {
        return Err(ToolError::new(ErrorCode::ExecutionFailed, "cannot start the command"));
    }
    if !verified_exit || cause.is_empty() {
        tools.unclean.store(true, Ordering::Release);
        return Err(ToolError::new(ErrorCode::IoError, "command process cleanup is unverified"));
    }
    let (state, failure_code, exit_code) = match cause {
        "cancelled" => {
            return Err(ToolError::new(ErrorCode::Cancelled, "the command was cancelled"));
        }
        "owner_lost" => {
            return Err(ToolError::new(ErrorCode::IoError, "command process lost its owner before verified cleanup"));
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
        "stdout_truncated": stdout.truncated(),
        "stderr_truncated": stderr.truncated(),
    });
    // A stream too long for the frame keeps its beginning and end inline, all of it in a file.
    let budget = (super::FRAME_LIMIT - 1_024)
        .saturating_sub(serde_json::to_vec(&result).map_or(0, |bytes| bytes.len()) + 2 * 128)
        / 2;
    for (name, stream) in [("stdout", stdout), ("stderr", stderr)] {
        let (preview, kept) = stream.keep(budget)?;
        result[name] = json!(preview);
        if let Some(path) = kept {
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
            let cancelled = resetting.load(Ordering::Acquire) || control.is_some_and(|control| control.cancelled());
            if cancelled || now >= deadline {
                // SAFETY: signals the guard this function started.
                unsafe { libc::kill(pid, if cancelled { libc::SIGTERM } else { libc::SIGALRM }) };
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

/// The stream as inline text and whether it needs its file: when it is not UTF-8, or too long
/// for the inline limit or the frame. Then its beginning and end are inline, from `head` alone
/// or, when more was read than memory keeps, from `head` and the latest bytes `tail`.
fn preview(head: &[u8], tail: Option<&[u8]>, budget: usize) -> (String, bool) {
    let text = String::from_utf8_lossy(head);
    if tail.is_none() && super::json_prefix(&text, INLINE_LIMIT_BYTES, budget).len() == text.len() {
        return (text.into_owned(), std::str::from_utf8(head).is_err());
    }
    const GAP: &str = "\n...\n";
    let half = INLINE_LIMIT_BYTES / 2;
    let half_budget = budget.saturating_sub(GAP.len() + 2) / 2;
    let first = super::json_prefix(&text, half, half_budget);
    let end = match tail {
        // The latest bytes may begin inside a character.
        Some(tail) => {
            let inside = tail.iter().take(3).take_while(|byte| *byte & 0xC0 == 0x80).count();
            String::from_utf8_lossy(&tail[inside..]).into_owned()
        }
        None => text[first.len()..].to_owned(),
    };
    let last = end.len() - super::json_prefix(&end.chars().rev().collect::<String>(), half, half_budget).len();
    let last = (last..=end.len()).find(|at| end.is_char_boundary(*at)).unwrap_or(end.len());
    (format!("{first}{GAP}{}", &end[last..]), true)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let directory = std::env::temp_dir().join(format!("hg-command-{}", uuid::Uuid::new_v4().simple()));
        directory.join("outputs/0b6a9f9e-3f2c-4c1e-9a55-1d2e3f4a5b6c.stdout.tmp")
    }

    #[test]
    fn output_that_fits_stays_inline_and_writes_nothing() {
        let path = scratch();
        let mut stream = Stream::new(path.clone());
        stream.push(b"hello\n");
        assert!(!stream.truncated());
        assert_eq!(stream.keep(200_000).unwrap(), ("hello\n".to_owned(), None));
        assert!(!path.parent().unwrap().exists());
    }

    #[test]
    fn long_output_is_kept_whole_with_its_beginning_and_end_inline() {
        let path = scratch();
        let expected = (1..=400_000).map(|n| format!("{n}\n")).collect::<String>();
        let mut stream = Stream::new(path.clone());
        for chunk in expected.as_bytes().chunks(16_384) {
            stream.push(chunk);
        }
        assert!(!stream.truncated());
        let (inline, kept) = stream.keep(200_000).unwrap();
        assert!(inline.starts_with("1\n2\n3\n") && inline.ends_with("399999\n400000\n"));
        assert!(inline.contains("\n...\n") && inline.len() <= INLINE_LIMIT_BYTES + 8);
        let kept = kept.unwrap();
        assert!(kept.to_string_lossy().ends_with(".stdout"));
        assert!(std::fs::read_to_string(&kept).unwrap() == expected, "the file is not the whole output");
        assert!(!path.exists());
        std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn the_file_stops_at_its_limit_and_an_abandoned_one_is_removed() {
        let path = scratch();
        let mut stream = Stream::new(path.clone());
        let chunk = vec![b'x'; 1 << 20];
        for _ in 0..65 {
            stream.push(&chunk);
        }
        stream.push("末尾".as_bytes());
        assert!(stream.truncated());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), OUTPUT_FILE_LIMIT);
        let (inline, _) = stream.keep(200_000).unwrap();
        assert!(inline.ends_with("x末尾"), "the inline end is the output's real end");

        let abandoned = scratch();
        let mut stream = Stream::new(abandoned.clone());
        stream.push(&chunk);
        assert!(abandoned.exists());
        drop(stream);
        assert!(!abandoned.exists());
        for path in [path, abandoned] {
            std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
        }
    }
}
