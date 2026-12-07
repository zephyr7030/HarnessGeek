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
        wake::{Signal, WakeSources, unblock_child_signal},
    };
    use chrono::{SecondsFormat, Utc};
    use contract::{ErrorCode, UuidV4};
    use domain::{
        ACTIVE_DAEMON_WAKE_SOCKET, DAEMON_ACTIVE_DUE_PREFIX, DAEMON_ALARM_WAKE, DAEMON_APP_WAKE,
        DAEMON_IDLE_EXIT, DAEMON_MAINTENANCE_DUE_PREFIX, DAEMON_NEXT_DUE_PREFIX, DAEMON_READY_LINE,
        DAEMON_WATCH_NETWORK_LINE, DaemonStart, DomainError, ModuleIdentity, SUPERVISOR_ALARM_ENV,
    };
    use persistence::{FaultFileStore, FaultRecord, FaultRole};
    use std::{
        fs,
        io::{self, Read, Write},
        os::{
            fd::AsRawFd,
            unix::process::{CommandExt, ExitStatusExt},
        },
        path::Path,
        process::{Child, Command, ExitCode, ExitStatus, Stdio},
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
                eprintln!(
                    "{} harnessgeek-supervisor: {}",
                    stderr_log::utc_timestamp(),
                    error.reason
                );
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
        let mut sources = loop {
            match WakeSources::new(identity) {
                Ok(sources) => break sources,
                Err(error) => log_error(&canonical_base, "cannot initialize wake sources", &error),
            }
            thread::sleep(SOURCE_RETRY);
        };
        let mut reason = DaemonStart::Boot;
        let mut alarm_available = false;
        loop {
            let started = Instant::now();
            if matches!(reason, DaemonStart::Boot | DaemonStart::Restart) {
                let probe_due = Utc::now().timestamp_millis().saturating_add(60_000);
                alarm_available = match sources
                    .arm(Some(probe_due))
                    .and_then(|()| sources.arm(None))
                {
                    Ok(()) => true,
                    Err(error) => {
                        log_error(&canonical_base, "cannot initialize wake alarm", &error);
                        false
                    }
                };
            }
            if let Err(error) = sources.bind_app() {
                log_error(&canonical_base, "cannot listen for an App wake", &error);
            }
            if let Err(error) = sources.park_network() {
                log_error(
                    &canonical_base,
                    "cannot suspend route notifications",
                    &error,
                );
                let _ = sources.watch_network(false);
            }

            let mut command = Command::new(&daemon);
            command
                .arg(reason.argument())
                .env(
                    SUPERVISOR_ALARM_ENV,
                    if alarm_available { "1" } else { "0" },
                )
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(if canonical_base.is_dir() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                });
            unsafe {
                command.pre_exec(|| {
                    unblock_child_signal()?;
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    log_error(&canonical_base, "cannot spawn daemon", &error);
                    let _ = sources.watch_network(false);
                    thread::sleep(backoff.after_run(started.elapsed()));
                    reason = DaemonStart::Restart;
                    continue;
                }
            };
            let outcome = supervise_child(&mut sources, &mut child, &canonical_base);
            let _ = sources.watch_network(false);
            match outcome {
                Ok((status, protocol)) if status.code() == Some(i32::from(DAEMON_IDLE_EXIT)) => {
                    backoff = RestartBackoff::default();
                    reason = if protocol.app_wake_pending {
                        DaemonStart::Wake
                    } else {
                        wait_for_wake(&mut sources, &canonical_base, protocol)
                    };
                    continue;
                }
                Ok((status, _)) => {
                    release_after_crash(identity, &canonical_base);
                    if canonical_base.is_dir()
                        && let Err(error) = record_exit(&canonical_base, status)
                    {
                        log_error(&canonical_base, "cannot record daemon exit", &error.reason);
                    }
                }
                Err(error) => {
                    log_error(&canonical_base, "cannot supervise daemon", &error);
                    let _ = child.kill();
                    let _ = child.wait();
                    release_after_crash(identity, &canonical_base);
                }
            }
            thread::sleep(backoff.after_run(started.elapsed()));
            reason = DaemonStart::Restart;
        }
    }

    fn wait_for_wake(sources: &mut WakeSources, base: &Path, protocol: Handoff) -> DaemonStart {
        let mut alarm_armed = false;
        loop {
            let mut degraded = false;
            if let Err(error) = sources.bind_app() {
                log_error(base, "cannot listen for an App wake", &error);
                degraded = true;
            }
            if !alarm_armed {
                match sources.arm(protocol.next_due) {
                    Ok(()) => alarm_armed = true,
                    Err(error) => {
                        log_error(base, "cannot apply idle alarm handoff", &error);
                        degraded = true;
                    }
                }
            }
            if let Err(error) = sources.watch_network(protocol.watch_network) {
                log_error(base, "cannot listen for route notifications", &error);
                degraded = true;
            }
            let timeout = if degraded { SOURCE_RETRY_MILLIS } else { -1 };
            match sources.wait(timeout) {
                Ok(Signal::App) => return DaemonStart::Wake,
                Ok(Signal::Alarm) => return DaemonStart::Alarm,
                Ok(Signal::Network) => match sources.debounce_network() {
                    Ok(Signal::App) => return DaemonStart::Wake,
                    Ok(Signal::Alarm) => return DaemonStart::Alarm,
                    Ok(_) => return DaemonStart::Network,
                    Err(error) => {
                        log_error(base, "route debounce failed", &error);
                        let _ = sources.watch_network(false);
                        return DaemonStart::Network;
                    }
                },
                Ok(_) => (),
                Err(error) => {
                    log_error(base, "wake source failed", &error);
                    thread::sleep(SOURCE_RETRY);
                }
            }
        }
    }

    fn supervise_child(
        sources: &mut WakeSources,
        child: &mut Child,
        base: &Path,
    ) -> io::Result<(ExitStatus, Handoff)> {
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let mut log = stderr_log::Stream::new(base.join("logs"));
        let mut handoff = Handoff::default();
        let mut awaiting_ready = true;
        if let Some(pipe) = &stdout {
            sources.watch_pipe(pipe.as_raw_fd(), false)?;
        }
        if let Some(pipe) = &stderr {
            sources.watch_pipe(pipe.as_raw_fd(), true)?;
        }
        loop {
            if let Some(status) = child.try_wait()? {
                let stdout_result = if let Some(pipe) = &mut stdout {
                    (|| -> io::Result<()> {
                        while matches!(
                            read_pipe(pipe, |bytes| handoff.push(bytes))?,
                            PipeRead::Bytes
                        ) {}
                        Ok(())
                    })()
                } else {
                    Ok(())
                };
                if let Some(pipe) = &mut stderr {
                    while matches!(
                        read_pipe(pipe, |bytes| {
                            log.push(bytes);
                            Ok(())
                        })?,
                        PipeRead::Bytes
                    ) {}
                }
                stdout_result?;
                return Ok((status, handoff));
            }
            let signal = if awaiting_ready {
                // A second epoll_wait releases EPOLLWAKEUP even if the child still needs it.
                sources.poll_child(
                    stdout.as_ref().map(AsRawFd::as_raw_fd),
                    stderr.as_ref().map(AsRawFd::as_raw_fd),
                )
            } else {
                let needs_bind = match sources.bind_app() {
                    Ok(()) => false,
                    Err(error) => {
                        log_error(base, "cannot listen for an App wake", &error);
                        true
                    }
                };
                let timeout = if needs_bind || handoff.rearm {
                    SOURCE_RETRY_MILLIS
                } else {
                    -1
                };
                sources.wait(timeout)
            };
            match signal {
                Ok(Signal::Stdout) => {
                    if let Some(pipe) = &mut stdout
                        && matches!(
                            read_pipe(pipe, |bytes| handoff.push(bytes))?,
                            PipeRead::Closed
                        )
                    {
                        stdout = None;
                    }
                }
                Ok(Signal::Stderr) => {
                    if let Some(pipe) = &mut stderr
                        && matches!(
                            read_pipe(pipe, |bytes| {
                                log.push(bytes);
                                Ok(())
                            })?,
                            PipeRead::Closed
                        )
                    {
                        stderr = None;
                    }
                }
                Ok(Signal::App) => {
                    if let Err(error) = forward_wake(base, DAEMON_APP_WAKE) {
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) {
                            handoff.app_wake_pending = true;
                        } else if error.kind() != io::ErrorKind::WouldBlock {
                            log_error(base, "cannot forward App wake", &error);
                        }
                    }
                }
                Ok(Signal::Alarm) => {
                    handoff.rearm = true;
                    awaiting_ready = true;
                    if let Err(error) = forward_wake(base, DAEMON_ALARM_WAKE) {
                        log_error(base, "cannot forward alarm wake", &error);
                        // The live socket can disappear during a normal idle exit or fill briefly.
                        if !matches!(
                            error.kind(),
                            io::ErrorKind::NotFound
                                | io::ErrorKind::ConnectionRefused
                                | io::ErrorKind::WouldBlock
                        ) {
                            return Err(error);
                        }
                    }
                }
                Ok(_) => (),
                Err(error) => {
                    log_error(base, "wake source failed while daemon was running", &error);
                    thread::sleep(SOURCE_RETRY);
                }
            }
            if std::mem::take(&mut handoff.ready) {
                awaiting_ready = false;
                handoff.rearm = true;
                sources.watch_network(false)?;
            }
            if !awaiting_ready && handoff.rearm {
                match sources.arm(
                    handoff
                        .active_due
                        .into_iter()
                        .chain(handoff.maintenance_due)
                        .min(),
                ) {
                    Ok(()) => handoff.rearm = false,
                    Err(error) => log_error(base, "cannot project daemon alarm", &error),
                }
            }
        }
    }

    fn forward_wake(base: &Path, wake: u8) -> io::Result<()> {
        use std::os::unix::net::UnixDatagram;
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        socket.send_to(&[wake], base.join(ACTIVE_DAEMON_WAKE_SOCKET))?;
        Ok(())
    }

    enum PipeRead {
        Bytes,
        Pending,
        Closed,
    }

    fn read_pipe(
        pipe: &mut impl Read,
        mut push: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<PipeRead> {
        let mut bytes = [0_u8; 8192];
        loop {
            match pipe.read(&mut bytes) {
                Ok(0) => return Ok(PipeRead::Closed),
                Ok(size) => {
                    push(&bytes[..size])?;
                    return Ok(PipeRead::Bytes);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Ok(PipeRead::Pending);
                }
                Err(error) => return Err(error),
            }
        }
    }

    #[derive(Default)]
    struct Handoff {
        ready: bool,
        active_due: Option<i64>,
        maintenance_due: Option<i64>,
        rearm: bool,
        next_due: Option<i64>,
        watch_network: bool,
        app_wake_pending: bool,
        line: Vec<u8>,
    }

    impl Handoff {
        fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
            for part in bytes.split_inclusive(|byte| *byte == b'\n') {
                if self.line.len() + part.len() > 128 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "oversized daemon lifecycle line",
                    ));
                }
                self.line.extend_from_slice(part);
                if self.line.last() != Some(&b'\n') {
                    continue;
                }
                let line = std::str::from_utf8(&self.line)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
                    .trim_end_matches(['\r', '\n']);
                if line == DAEMON_READY_LINE {
                    // The daemon's wake socket is live (again): a wake that could not be
                    // forwarded while it was closed has been taken over by the daemon.
                    self.ready = true;
                    self.app_wake_pending = false;
                } else if line == DAEMON_WATCH_NETWORK_LINE {
                    self.watch_network = true;
                } else if let Some(time) = line.strip_prefix(DAEMON_NEXT_DUE_PREFIX) {
                    self.next_due = Some(parse_due(time)?);
                } else if let Some(time) = line.strip_prefix(DAEMON_ACTIVE_DUE_PREFIX) {
                    self.active_due = parse_projection(time)?;
                    self.rearm = true;
                } else if let Some(time) = line.strip_prefix(DAEMON_MAINTENANCE_DUE_PREFIX) {
                    self.maintenance_due = parse_projection(time)?;
                    self.rearm = true;
                }
                self.line.clear();
            }
            Ok(())
        }
    }

    fn parse_projection(value: &str) -> io::Result<Option<i64>> {
        (!value.is_empty()).then(|| parse_due(value)).transpose()
    }

    fn parse_due(value: &str) -> io::Result<i64> {
        value
            .parse::<i64>()
            .ok()
            .filter(|time| *time > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid next due timestamp"))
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
            forward_wake(&root, DAEMON_APP_WAKE).unwrap();
            let result = socket.recv(&mut [0; 1]);
            drop(socket);
            fs::remove_file(path).unwrap();
            fs::remove_dir(root).unwrap();
            assert_eq!(result.unwrap(), 1);
        }

        #[test]
        fn startup_and_idle_handoff_are_independent_signals() {
            let mut handoff = Handoff::default();
            let first = format!(
                "{DAEMON_READY_LINE}\n{DAEMON_ACTIVE_DUE_PREFIX}130000\n{DAEMON_NEXT_DUE_PREFIX}12"
            );
            handoff.push(first.as_bytes()).unwrap();
            assert!(handoff.ready);
            assert_eq!(handoff.active_due, Some(130_000));
            assert_eq!(handoff.next_due, None);
            handoff
                .push(format!("0000\n{DAEMON_WATCH_NETWORK_LINE}\n").as_bytes())
                .unwrap();
            assert_eq!(handoff.next_due, Some(120_000));
            assert!(handoff.watch_network);
        }

        #[test]
        fn a_ready_daemon_takes_over_an_app_wake_it_missed() {
            let mut handoff = Handoff {
                app_wake_pending: true,
                ..Handoff::default()
            };
            handoff
                .push(format!("{DAEMON_READY_LINE}\n").as_bytes())
                .unwrap();
            assert!(handoff.ready);
            assert!(!handoff.app_wake_pending);
        }

        #[test]
        fn malformed_due_is_not_treated_as_a_disarmed_alarm() {
            let mut protocol = Handoff::default();
            let handoff = format!("{DAEMON_NEXT_DUE_PREFIX}-1\n");
            assert_eq!(
                protocol.push(handoff.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
