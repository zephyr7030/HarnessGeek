#[cfg(unix)]
fn main() -> std::process::ExitCode {
    // Magisk starts services with umask 0.
    unsafe { libc::umask(0o077) };
    let arguments = std::env::args().collect::<Vec<_>>();
    let mode = arguments.get(1).map(String::as_str);
    if mode == Some("guard") {
        return daemon::platform::guard::main(&arguments[2..]);
    }
    daemon::host::lifecycle::main(mode)
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(1)
}
