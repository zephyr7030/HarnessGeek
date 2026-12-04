use std::time::Duration;

pub mod stderr_log;
#[cfg(unix)]
mod wake;

const RESTART_DELAYS_SECONDS: [u64; 6] = [1, 2, 4, 8, 16, 30];
const CLEAN_RUN: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct RestartBackoff {
    failure_index: usize,
}

impl RestartBackoff {
    pub fn after_run(&mut self, run_time: Duration) -> Duration {
        if run_time >= CLEAN_RUN {
            self.failure_index = 0;
        }
        let delay = Duration::from_secs(
            RESTART_DELAYS_SECONDS[self.failure_index.min(RESTART_DELAYS_SECONDS.len() - 1)],
        );
        self.failure_index = (self.failure_index + 1).min(RESTART_DELAYS_SECONDS.len() - 1);
        delay
    }
}

#[cfg(unix)]
pub mod process {
    use super::{
        RestartBackoff, stderr_log,
        wake::{Signal, WakeSources},
    };
    use chrono::{SecondsFormat, Utc};
    use contract::{ErrorCode, UuidV4};
    use domain::{
        ACTIVE_DAEMON_WAKE_SOCKET, DAEMON_IDLE_EXIT, DAEMON_NEXT_DUE_PREFIX, DAEMON_READY_LINE,
        DaemonStart, DomainError, ModuleIdentity,
    };
    use persistence::{FaultFileStore, FaultRecord, FaultRole};
    use std::{
        fs,
        io::{self, BufRead, BufReader, Read, Write},
        os::unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
        path::Path,
        process::{Child, Command, ExitCode, ExitStatus, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    const SOURCE_RETRY: Duration = Duration::from_secs(1);
    const SOURCE_RETRY_MILLIS: i32 = SOURCE_RETRY.as_millis() as i32;

    pub fn main() -> ExitCode {
        // Magisk starts services with umask 0; the log and fault files are root's alone.
        unsafe { libc::umask(0o077) };
        match run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("harnessgeek-supervisor: {}", error.reason);
                ExitCode::from(1)
            }
        }
    }

    fn run() -> Result<(), DomainError> {
        let executable = fs::canonicalize(
            std::env::current_exe().map_err(|_| error("cannot resolve supervisor executable"))?,
        )
        .map_err(|_| error("cannot canonicalize supervisor executable"))?;
        let module_root = executable
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| error("supervisor is outside a module root"))?
            .to_path_buf();
        if executable != module_root.join("bin/harnessgeek-supervisor") {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "supervisor executable is outside its module root",
            ));
        }
        let identity = module_root
            .file_name()
            .and_then(|value| value.to_str())
            .and_then(ModuleIdentity::for_module_id)
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::PermissionDenied,
                    "supervisor module identity is invalid",
                )
            })?;
        let daemon = fs::canonicalize(module_root.join("bin/harnessgeekd"))
            .map_err(|_| error("cannot resolve daemon executable"))?;
        if daemon != module_root.join("bin/harnessgeekd") {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "daemon executable escapes its module root",
            ));
        }
        let canonical_base = identity.state_base();
        let mut backoff = RestartBackoff::default();
        let mut sources = None;
        let mut reason = DaemonStart::Boot;
        loop {
            if sources.is_none() {
                sources = match WakeSources::new(identity) {
                    Ok(sources) => Some(sources),
                    Err(error) => {
                        log_error(&canonical_base, "cannot initialize wake sources", &error);
                        None
                    }
                };
            }
            // The daemon's stderr outlives the process that wrote it: it is the only record of a
            // panic, which the fault store reports as an exit code alone. The log lives in the
            // daemon's state base, which the daemon creates on its first start, so stderr is kept
            // once that base exists.
            let log_directory = canonical_base.is_dir().then(|| canonical_base.join("logs"));
            let started = Instant::now();
            let mut command = Command::new(&daemon);
            command
                .arg(reason.argument())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(if log_directory.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                });
            unsafe {
                command.pre_exec(|| {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(spawn_error) => {
                    // A daemon that never started writes no stderr and leaves no fault record, so
                    // this line is the whole record of the failure.
                    if let Some(directory) = &log_directory {
                        let ts = stderr_log::utc_timestamp();
                        let _ = stderr_log::append(
                            directory,
                            format!(
                                "{ts} harnessgeek-supervisor: cannot spawn {}: {spawn_error}\n",
                                daemon.display()
                            )
                            .as_bytes(),
                        );
                    }
                    thread::sleep(backoff.after_run(started.elapsed()));
                    reason = DaemonStart::Restart;
                    continue;
                }
            };
            let draining =
                child
                    .stderr
                    .take()
                    .zip(log_directory.clone())
                    .map(|(stderr, directory)| {
                        thread::spawn(move || stderr_log::drain(stderr, &directory))
                    });
            let (ready, startup) = mpsc::sync_channel(1);
            let stdout = child.stdout.take().expect("daemon stdout is piped");
            let handoff = thread::spawn(move || read_handoff(stdout, ready));
            // Wait for startup before the next epoll_wait releases the alarm's wake source.
            if reason == DaemonStart::Alarm
                && let Err(error) = startup.recv()
            {
                log_error(
                    &canonical_base,
                    "daemon exited before completing startup",
                    &error,
                );
            }
            let status = wait_child(&mut sources, child, &canonical_base);
            if let Some(draining) = draining {
                let _ = draining.join();
            }
            let due = handoff
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("daemon stdout reader panicked")));
            match status {
                Ok(status) if status.code() == Some(i32::from(DAEMON_IDLE_EXIT)) => {
                    backoff = RestartBackoff::default();
                    match (sources.as_mut(), due) {
                        (Some(sources), Ok(due)) => match sources.arm(due) {
                            Ok(()) => {
                                reason = wait_for_wake(sources, &canonical_base);
                                continue;
                            }
                            Err(error) => {
                                log_error(&canonical_base, "cannot arm idle daemon's alarm", &error)
                            }
                        },
                        (_, Err(error)) => {
                            log_error(&canonical_base, "invalid idle daemon handoff", &error)
                        }
                        (None, Ok(_)) => {}
                    }
                    // If the handoff could not be applied, have the daemon rebuild it from disk.
                    thread::sleep(SOURCE_RETRY);
                }
                Ok(status) => {
                    if canonical_base.is_dir()
                        && let Err(error) = record_exit(&canonical_base, status)
                    {
                        log_error(&canonical_base, "cannot record daemon exit", &error.reason);
                    }
                    thread::sleep(backoff.after_run(started.elapsed()));
                    release_after_crash(identity, &canonical_base);
                }
                Err(error) => {
                    log_error(&canonical_base, "cannot wait for daemon", &error);
                    thread::sleep(backoff.after_run(started.elapsed()));
                }
            }
            reason = DaemonStart::Restart;
        }
    }

    fn wait_for_wake(sources: &mut WakeSources, base: &Path) -> DaemonStart {
        loop {
            let timeout = match sources.bind_app() {
                Ok(()) => -1,
                Err(error) => {
                    log_error(base, "cannot listen for an App wake", &error);
                    SOURCE_RETRY_MILLIS
                }
            };
            match sources.wait(timeout) {
                Ok(Signal::App) => return DaemonStart::Wake,
                Ok(Signal::Alarm) => return DaemonStart::Alarm,
                Ok(_) => {}
                Err(error) => {
                    log_error(base, "wake source failed", &error);
                    thread::sleep(SOURCE_RETRY);
                }
            }
        }
    }

    fn wait_child(
        sources: &mut Option<WakeSources>,
        mut child: Child,
        base: &Path,
    ) -> io::Result<ExitStatus> {
        let Some(sources) = sources.as_mut() else {
            return child.wait();
        };
        sources.arm(None)?;
        // Closing this socket delivers child completion alongside any App wakes. This also lets
        // the supervisor consume wake requests while the daemon is already running.
        let (finished, active) = match UnixStream::pair().and_then(|(finished, active)| {
            sources.watch_child(&finished)?;
            Ok((finished, active))
        }) {
            Ok(signal) => signal,
            Err(error) => {
                log_error(base, "cannot watch daemon completion", &error);
                return child.wait();
            }
        };
        let waiter = thread::spawn(move || {
            let result = child.wait();
            drop(active);
            result
        });
        loop {
            let timeout = match sources.bind_app() {
                Ok(()) => -1,
                Err(error) => {
                    log_error(base, "cannot listen for an App wake", &error);
                    SOURCE_RETRY_MILLIS
                }
            };
            match sources.wait(timeout) {
                Ok(Signal::Child) => break,
                Ok(Signal::App) => forward_app_wake(base),
                Ok(_) => {}
                Err(error) => {
                    log_error(base, "wake source failed while daemon was active", &error);
                    if waiter.is_finished() {
                        break;
                    }
                    thread::sleep(SOURCE_RETRY);
                }
            }
        }
        drop(finished);
        waiter
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("daemon waiter panicked")))
    }

    fn forward_app_wake(base: &Path) {
        use std::os::unix::net::UnixDatagram;
        let result = UnixDatagram::unbound().and_then(|socket| {
            socket.set_nonblocking(true)?;
            socket.send_to(&[1], base.join(ACTIVE_DAEMON_WAKE_SOCKET))
        });
        if let Err(error) = result
            && !matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::WouldBlock
            )
        {
            log_error(base, "cannot forward an App wake", &error);
        }
    }

    fn read_handoff(reader: impl Read, started: mpsc::SyncSender<()>) -> io::Result<Option<i64>> {
        let mut due = None;
        for line in BufReader::new(reader).lines() {
            let line = line?;
            if line == DAEMON_READY_LINE {
                let _ = started.try_send(());
            } else if let Some(timestamp) = line.strip_prefix(DAEMON_NEXT_DUE_PREFIX) {
                due = timestamp.parse::<i64>().ok().filter(|time| *time > 0);
                if due.is_none() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid next due timestamp",
                    ));
                }
            }
        }
        Ok(due)
    }

    fn record_exit(base: &Path, status: ExitStatus) -> Result<(), DomainError> {
        let now = Utc::now();
        let record = FaultRecord {
            record_id: new_uuid()?,
            at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
            component: "harnessgeek-supervisor".to_owned(),
            code: "DAEMON_EXIT".to_owned(),
            phase: "supervise".to_owned(),
            product_version: env!("CARGO_PKG_VERSION").to_owned(),
            boot_id: read_boot_id()?,
            runtime_instance_id: None,
            execution_id: None,
            exit_code: status.code(),
            signal: status.signal(),
            repeat_count: 1,
        };
        let now_ms = u64::try_from(now.timestamp_millis())
            .map_err(|_| error("supervisor clock is invalid"))?;
        FaultFileStore::new(base, FaultRole::Supervisor).append(record, now_ms)
    }

    fn release_after_crash(identity: ModuleIdentity, base: &Path) {
        // A named kernel wake lock can outlive the crashed process. The next daemon has not started.
        let released = fs::OpenOptions::new()
            .write(true)
            .open("/sys/power/wake_unlock")
            .and_then(|mut file| file.write_all(identity.wake_lock_name().as_bytes()));
        if let Err(error) = released
            && !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOENT))
        {
            log_error(
                base,
                "cannot release the crashed daemon's wake lock",
                &error,
            );
        }
    }

    fn log_error(base: &Path, context: &str, error: &impl std::fmt::Display) {
        let ts = stderr_log::utc_timestamp();
        let line = format!("{ts} harnessgeek-supervisor: {context}: {error}\n");
        eprint!("{line}");
        if base.is_dir() {
            let _ = stderr_log::append(&base.join("logs"), line.as_bytes());
        }
    }

    fn read_boot_id() -> Result<UuidV4, DomainError> {
        let value = fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(|_| error("cannot read boot id"))?;
        UuidV4::parse(value.trim().to_owned()).map_err(|_| error("boot id is invalid"))
    }

    fn new_uuid() -> Result<UuidV4, DomainError> {
        UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
            .map_err(|_| error("UUID generation failed"))
    }

    const fn error(reason: &'static str) -> DomainError {
        DomainError::new(ErrorCode::IoError, reason)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn active_app_wake_is_forwarded_to_the_daemon_socket() {
            use std::os::unix::net::UnixDatagram;
            let root = std::env::temp_dir().join(format!("hg-r2-forward-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let path = root.join(ACTIVE_DAEMON_WAKE_SOCKET);
            let socket = UnixDatagram::bind(&path).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            forward_app_wake(&root);
            let result = socket.recv(&mut [0; 1]);
            drop(socket);
            fs::remove_file(path).unwrap();
            fs::remove_dir(root).unwrap();
            assert_eq!(result.unwrap(), 1);
        }

        #[test]
        fn startup_and_idle_handoff_are_independent_signals() {
            let (ready, startup) = mpsc::sync_channel(1);
            let handoff = format!("{DAEMON_READY_LINE}\n{DAEMON_NEXT_DUE_PREFIX}120000\n");
            assert_eq!(
                read_handoff(handoff.as_bytes(), ready).unwrap(),
                Some(120_000)
            );
            assert_eq!(startup.try_recv(), Ok(()));
        }

        #[test]
        fn malformed_due_is_not_treated_as_a_disarmed_alarm() {
            let (ready, _) = mpsc::sync_channel(1);
            let handoff = format!("{DAEMON_NEXT_DUE_PREFIX}-1\n");
            assert_eq!(
                read_handoff(handoff.as_bytes(), ready).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
