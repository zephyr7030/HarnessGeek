//! `harnessgeekd guard <status fd> <lifetime fd> -- <program> <argument>...`: runs one command in a
//! process group of its own that cannot leave it (setsid and setpgid fail with EPERM), reaps
//! everything the command starts, and stops the whole group when the command exits, on SIGALRM
//! (the deadline), on SIGTERM (a cancellation) or when the daemon's end of `lifetime` closes.
//!
//! The status pipe gets `started <pid> <start ticks>` once the command runs and, only after the
//! group is gone, `<cause> <exit code>`: a status without its last line means the cleanup was
//! not verified.

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{FromRawFd, RawFd},
        unix::process::{CommandExt, ExitStatusExt},
    },
    process::{Command, ExitCode},
    sync::atomic::{AtomicI32, Ordering},
    thread,
    time::{Duration, Instant},
};

static TERMINATION: AtomicI32 = AtomicI32::new(0);

pub fn main(arguments: &[String]) -> ExitCode {
    let parsed = (|| {
        let [status, lifetime, separator, program, rest @ ..] = arguments else {
            return None;
        };
        let status: RawFd = status.parse().ok().filter(|fd| *fd >= 3)?;
        let lifetime: RawFd = lifetime.parse().ok().filter(|fd| *fd >= 3 && *fd != status)?;
        (separator == "--" && !program.is_empty()).then_some((status, lifetime, program, rest))
    })();
    let Some((status, lifetime, program, rest)) = parsed else {
        return ExitCode::from(125);
    };
    match run(status, lifetime, program, rest) {
        Ok(()) => ExitCode::SUCCESS,
        Err(step) => {
            eprintln!("harnessgeekd guard: {step}: {}", std::io::Error::last_os_error());
            ExitCode::from(125)
        }
    }
}

fn run(status: RawFd, lifetime: RawFd, program: &str, arguments: &[String]) -> Result<(), &'static str> {
    // SAFETY: plain prctl, signal and fcntl calls on this process and its own descriptors.
    unsafe {
        if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0 {
            return Err("cannot become a subreaper");
        }
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGALRM] {
            if libc::signal(signal, on_signal as *const () as libc::sighandler_t) == libc::SIG_ERR {
                return Err("cannot handle a signal");
            }
        }
        let mut signals = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut signals);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGALRM] {
            libc::sigaddset(&mut signals, signal);
        }
        if libc::sigprocmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut()) != 0 {
            return Err("cannot unblock signals");
        }
        for fd in [status, lifetime] {
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err("cannot keep a descriptor from the command");
            }
        }
    }
    // SAFETY: the daemon passed these descriptors for this process alone.
    let (mut status, mut lifetime) = unsafe { (File::from_raw_fd(status), File::from_raw_fd(lifetime)) };
    let mut command = Command::new(program);
    command.args(arguments);
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            confine()
        });
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            let _ = writeln!(status, "spawn_failed -");
            return Err("cannot start the command");
        }
    };
    let group = child.id() as i32;
    let ended: Result<(&'static str, Option<i32>), &'static str> = (|| {
        let ticks = start_ticks(group).ok_or("cannot read the command's start time")?;
        writeln!(status, "started {group} {ticks}").map_err(|_| "cannot write the status")?;
        // Whatever ends the wait, the group is stopped before the guard reports or exits.
        loop {
            match TERMINATION.load(Ordering::SeqCst) {
                libc::SIGTERM | libc::SIGINT => return Ok(("cancelled", None)),
                libc::SIGALRM => return Ok(("timeout", None)),
                _ => {}
            }
            if closed(&mut lifetime) {
                return Ok(("owner_lost", None));
            }
            match child.try_wait() {
                Ok(Some(exit)) => {
                    return Ok(("exited", exit.code().or_else(|| exit.signal().map(|signal| 128 + signal))));
                }
                Ok(None) => {}
                Err(_) => return Err("cannot wait for the command"),
            }
            thread::sleep(Duration::from_millis(20));
        }
    })();
    if !stop_group(group).map_err(|()| "cannot signal the command's group")? {
        return Err("the command's group outlived SIGKILL");
    }
    let (cause, exit_code) = ended?;
    writeln!(status, "{cause} {}", exit_code.map_or_else(|| "-".to_owned(), |code| code.to_string()))
        .map_err(|_| "cannot write the status")
}

extern "C" fn on_signal(signal: i32) {
    TERMINATION.store(signal, Ordering::SeqCst);
}

/// SIGTERM, then SIGKILL, until no child is left and the group is gone; false if it outlasts both.
fn stop_group(group: i32) -> Result<bool, ()> {
    signal_group(group, libc::SIGTERM)?;
    if reaped(group, Instant::now() + Duration::from_secs(2))? {
        return Ok(true);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        signal_group(group, libc::SIGKILL)?;
        if reaped(group, Instant::now() + Duration::from_millis(50))? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

fn signal_group(group: i32, signal: i32) -> Result<(), ()> {
    // SAFETY: a signal to this guard's own process group.
    if unsafe { libc::kill(-group, signal) } != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    {
        return Err(());
    }
    Ok(())
}

fn reaped(group: i32, deadline: Instant) -> Result<bool, ()> {
    loop {
        let no_children = loop {
            let mut status = 0;
            // SAFETY: reaps any child of this subreaper without blocking.
            match unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) } {
                0 => break false,
                pid if pid > 0 => continue,
                _ => match std::io::Error::last_os_error().raw_os_error() {
                    Some(libc::ECHILD) => break true,
                    Some(libc::EINTR) => continue,
                    _ => return Err(()),
                },
            }
        };
        // SAFETY: signal 0 only asks whether the group still exists.
        let gone = unsafe { libc::kill(-group, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if no_children && gone {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Whether the daemon's end of `lifetime` closed. A poll a signal interrupted is asked again on
/// the next turn.
fn closed(lifetime: &mut File) -> bool {
    let mut descriptor = libc::pollfd {
        fd: std::os::fd::AsRawFd::as_raw_fd(lifetime),
        events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
        revents: 0,
    };
    // SAFETY: polls one descriptor this process owns without waiting.
    let ready = unsafe { libc::poll(&mut descriptor, 1, 0) };
    ready > 0 && matches!(lifetime.read(&mut [0]), Ok(0))
}

/// The kernel start time of `pid`, which tells it apart from a later process with its number.
pub(crate) fn start_ticks(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.get(stat.rfind(')')? + 2..)?.split_whitespace().nth(19)?.parse().ok()
}

/// A seccomp filter that makes setpgid and setsid fail with EPERM, so nothing the command starts
/// leaves its group.
fn confine() -> std::io::Result<()> {
    const LOAD_WORD: u16 = 0x20;
    const JUMP_EQUAL: u16 = 0x15;
    const RETURN: u16 = 0x06;
    const KILL_PROCESS: u32 = 0x8000_0000;
    const ALLOW: u32 = 0x7fff_0000;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    let deny = 0x0005_0000 | libc::EPERM as u32;
    let rule = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let mut filter = [
        rule(LOAD_WORD, 0, 0, 4),
        rule(JUMP_EQUAL, 1, 0, ARCH),
        rule(RETURN, 0, 0, KILL_PROCESS),
        rule(LOAD_WORD, 0, 0, 0),
        rule(JUMP_EQUAL, 0, 1, libc::SYS_setpgid as u32),
        rule(RETURN, 0, 0, deny),
        rule(JUMP_EQUAL, 0, 1, libc::SYS_setsid as u32),
        rule(RETURN, 0, 0, deny),
        rule(RETURN, 0, 0, ALLOW),
    ];
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
    // SAFETY: installs a filter on this (child) process before exec.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0
        || unsafe { libc::prctl(libc::PR_SET_SECCOMP, 2, std::ptr::addr_of!(program)) } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
