//! Magisk-hosted Android mother-tool primitives (S-MAGISK-005, S-AUTH-ANDROID-001).

use crate::{
    HelperFamily, HelperHello, HelperRegistry, SourceGeneration,
    error::{ErrorCode, ToolError},
};
use super::socket::{peer_uid, receive_json, receive_json_cancellable, send_json};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::{FileTypeExt, PermissionsExt}, net::{UnixListener, UnixStream}, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const HELPER_OPERATION_TIMEOUT: Duration = Duration::from_millis(10_000);
const CLIPBOARD_CHILD_TIMEOUT: Duration = Duration::from_millis(10_000);
const CLIPBOARD_CHILD_MAX_OUTPUT: u64 = 1_048_576;
const CLIPBOARD_CHILD_JAR_FD: i32 = 3;
const SHELL_UID: libc::uid_t = 2_000;

/// One authenticated helper socket. A transport failure poisons it so the host replaces
/// the helper instead of reading a late response for a newer request.
pub(crate) struct HelperConnection {
    stream: Mutex<UnixStream>,
    broken: AtomicBool,
    changed: Arc<dyn Fn() + Send + Sync>,
}

impl HelperConnection {
    pub(crate) fn new(
        stream: UnixStream,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, ToolError> {
        let monitor = stream.try_clone().map_err(|error| {
            ToolError::os(ErrorCode::IoError, "cannot watch helper socket", &error)
        })?;
        let watcher = Arc::clone(&changed);
        thread::Builder::new()
            .name("helper-disconnect".to_owned())
            .spawn(move || {
                // A zero event mask reports hangup and errors without consuming replies.
                let mut fd = libc::pollfd {
                    fd: monitor.as_raw_fd(),
                    events: 0,
                    revents: 0,
                };
                loop {
                    if unsafe { libc::poll(&mut fd, 1, -1) } >= 0
                        || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                    {
                        watcher();
                        break;
                    }
                }
            })
            .map_err(|error| {
                ToolError::os(
                    ErrorCode::IoError,
                    "cannot start helper socket watcher",
                    &error,
                )
            })?;
        Ok(Self {
            stream: Mutex::new(stream),
            broken: AtomicBool::new(false),
            changed,
        })
    }

    pub(crate) fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Acquire)
    }

    pub(crate) fn request(&self, request: &Value) -> Result<Value, ToolError> {
        let mut stream = self
            .stream
            .lock()
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "helper stream lock failed"))?;
        if self.is_broken() {
            return Err(helper_unavailable());
        }
        let exchange = (|| {
            stream
                .set_write_timeout(Some(HELPER_OPERATION_TIMEOUT))
                .map_err(|_| ToolError::new(ErrorCode::IoError, "helper timeout setup failed"))?;
            send_json(&mut stream, request)?;
            receive_json_cancellable::<Value>(&mut stream, HELPER_OPERATION_TIMEOUT, || Ok(()))
        })();
        match exchange.and_then(|response| decode_operation_response(&response)) {
            Err(error) if error.code == ErrorCode::Cancelled => {
                // Aborting mid-exchange leaves an unread frame on the socket; replace the helper
                // rather than letting a late reply desynchronize the next call.
                self.broken.store(true, Ordering::Release);
                (self.changed)();
                Err(error)
            }
            Err(error)
                if error.code == ErrorCode::IoError
                    || error.code == ErrorCode::ProtocolIncompatible =>
            {
                self.broken.store(true, Ordering::Release);
                (self.changed)();
                Err(ToolError::new(
                    ErrorCode::CapabilityUnavailable,
                    "framework helper transport failed",
                ))
            }
            other => other,
        }
    }
}

fn decode_operation_response(response: &Value) -> Result<Value, ToolError> {
    let object = response.as_object().ok_or_else(invalid_response)?;
    match object.get("ok").and_then(Value::as_bool) {
        Some(true) if object.len() == 2 => {
            object.get("result").cloned().ok_or_else(invalid_response)
        }
        Some(false) if object.len() == 2 => {
            let code = object
                .get("code")
                .and_then(Value::as_str)
                .and_then(|token| {
                    serde_json::from_value::<ErrorCode>(Value::String(token.to_owned())).ok()
                })
                .ok_or_else(invalid_response)?;
            Err(ToolError::new(code, "framework helper operation failed"))
        }
        _ => Err(invalid_response()),
    }
}

fn invalid_response() -> ToolError {
    ToolError::new(ErrorCode::IoError, "framework helper response is invalid")
}

fn helper_unavailable() -> ToolError {
    ToolError::new(
        ErrorCode::CapabilityUnavailable,
        "framework helper is unavailable",
    )
}

impl FrameworkProvider {
    pub(crate) fn request(self: &Arc<Self>, family: HelperFamily, request: Value) -> Result<Value, ToolError> {
        let usage = self.acquire(Some(family))?;
        let result = usage.connection.request(&request);
        if matches!(&result, Err(error) if error.code == ErrorCode::PermissionDenied) {
            usage.denied(family);
        }
        result
    }

    pub(crate) fn clipboard(
        self: &Arc<Self>,
        operation: &str,
        input: &Value,
    ) -> Result<Value, ToolError> {
        let usage = self.acquire(Some(HelperFamily::Clipboard))?;
        let result = run_clipboard_child(&usage.jar, operation, input);
        if matches!(&result, Err(error) if error.code == ErrorCode::PermissionDenied) {
            usage.denied(HelperFamily::Clipboard);
        }
        result
    }

    /// The default display's geometry, read from the framework.
    pub(crate) fn display_snapshot(
        self: &Arc<Self>,
    ) -> Result<Value, ToolError> {
        self
            .acquire(None)?
            .connection
            .request(&serde_json::json!({"operation": "display_snapshot"}))
    }

    /// The default network's DNS servers as `{"dns":[{"server":...}]}`.
    pub(crate) fn network_dns(self: &Arc<Self>) -> Result<Value, ToolError> {
        self
            .acquire(None)?
            .connection
            .request(&serde_json::json!({"operation": "network_dns"}))
    }

    pub(crate) fn default_network(self: &Arc<Self>) -> Result<crate::platform::helper_types::FrameworkDefaultNetwork, ToolError> {
        let result = self
            .acquire(None)?
            .connection
            .request(&serde_json::json!({
                "operation": crate::platform::helper_types::FRAMEWORK_DEFAULT_NETWORK_OPERATION,
            }))?;
        serde_json::from_value(result).map_err(|error| ToolError {
            code: ErrorCode::ProtocolIncompatible,
            reason: "invalid framework default-network response",
            os_error: None,
            peer_reason: Some(error.to_string()),
        })
    }

    /// Encodes the image at [source] as the bounded JPEG at [output], cropped to [region].
    pub(crate) fn image_transform(
        self: &Arc<Self>,
        source: &Path,
        output: &Path,
        region: Option<&crate::platform::visual_types::Region>,
    ) -> Result<Value, ToolError> {
        self.acquire(None)?.connection.request(
            &serde_json::json!({
                "operation": "image_transform",
                "source": source.to_string_lossy(),
                "output": output.to_string_lossy(),
                "region": region,
            }),
        )
    }
}

/// Runs one fixed clipboard child from the API-specific jar. This native launcher clears
/// supplementary groups and sets only GID/UID 2000 before `app_process`; the jar travels
/// as an inherited descriptor because the module root is not traversable by UID 2000.
pub(crate) fn run_clipboard_child(
    jar: &Path,
    operation: &str,
    input: &Value,
) -> Result<Value, ToolError> {
    let jar_file = File::open(jar).map_err(|_| child_failure())?;
    let jar_fd = jar_file.as_raw_fd();
    let payload = serde_json::to_vec(input).map_err(|_| {
        ToolError::new(
            ErrorCode::InternalError,
            "clipboard request encoding failed",
        )
    })?;
    let mut command = Command::new("/system/bin/app_process");
    command
        .env(
            "CLASSPATH",
            format!("/proc/self/fd/{CLIPBOARD_CHILD_JAR_FD}"),
        )
        .arg("/system/bin")
        .arg("com.harnessgeek.helper.HarnessGeekClipboardChild")
        .arg(operation)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(jar_fd, CLIPBOARD_CHILD_JAR_FD) < 0
                || libc::fcntl(CLIPBOARD_CHILD_JAR_FD, libc::F_SETFD, 0) < 0
                || libc::setgroups(0, std::ptr::null()) != 0
                || libc::setgid(SHELL_UID) != 0
                || libc::setuid(SHELL_UID) != 0
                || libc::getuid() != SHELL_UID
                || libc::getgid() != SHELL_UID
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|_| child_failure())?;
    drop(jar_file);
    let mut stdin = child.stdin.take().ok_or_else(child_failure)?;
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&payload);
    });
    let mut stdout = child.stdout.take().ok_or_else(child_failure)?;
    let reader = thread::spawn(move || {
        let mut output = Vec::new();
        let read = (&mut stdout)
            .take(CLIPBOARD_CHILD_MAX_OUTPUT + 1)
            .read_to_end(&mut output);
        read.map(|_| output)
    });
    let deadline = Instant::now() + CLIPBOARD_CHILD_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(_) => break Err(child_failure()),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break Err(ToolError::new(
                ErrorCode::Timeout,
                "clipboard child did not complete",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    };
    let _ = writer.join();
    let output = reader
        .join()
        .map_err(|_| child_failure())?
        .map_err(|_| child_failure())?;
    let status = status?;
    if !status.success() || output.len() as u64 > CLIPBOARD_CHILD_MAX_OUTPUT {
        return Err(child_failure());
    }
    let response: Value = serde_json::from_slice(&output).map_err(|_| child_failure())?;
    decode_operation_response(&response)
}

fn child_failure() -> ToolError {
    ToolError::new(ErrorCode::IoError, "clipboard child failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, sync::mpsc};

    #[test]
    fn a_request_waiting_on_a_broken_connection_cannot_consume_a_stale_reply() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let connection = Arc::new(
            HelperConnection::new(stream, Arc::new(|| {})).unwrap(),
        );
        let inflight = connection.stream.lock().unwrap();
        let (entered, waiting) = mpsc::sync_channel(0);
        let worker = {
            let connection = Arc::clone(&connection);
            thread::spawn(move || {
                entered.send(()).unwrap();
                connection.request(&serde_json::json!({"operation": "display_snapshot"}))
            })
        };
        waiting.recv().unwrap();
        send_json(&mut peer, &serde_json::json!({"ok": true, "result": "stale reply"})).unwrap();
        connection.broken.store(true, Ordering::Release);
        drop(inflight);

        let error = worker.join().unwrap().unwrap_err();
        assert_eq!(error.code, ErrorCode::CapabilityUnavailable);
        let error = peer.read(&mut [0]).unwrap_err();
        assert!(matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
    }
}

const HELPER_IDLE_PERIOD: Duration = Duration::from_secs(30);

/// An actual framework request waits for Android's boot-completed boundary.
fn framework_boot_completed() -> bool {
    fixed_property("sys.boot_completed").is_ok_and(|value| value == "1")
}

pub(crate) fn fixed_property(name: &str) -> Result<String, ToolError> {
    let output = Command::new("/system/bin/getprop")
        .arg(name)
        .output()
        .map_err(|_| io_error("cannot read Android property"))?;
    if !output.status.success() {
        return Err(io_error("Android property query failed"));
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| io_error("Android property is empty"))
}

struct FrameworkHelper {
    child: Child,
    connection: Arc<HelperConnection>,
    jar: PathBuf,
    socket_path: PathBuf,
}

struct FrameworkHelperLaunch {
    child: Option<Child>,
    socket_path: Option<PathBuf>,
}

impl FrameworkHelperLaunch {
    fn finish(mut self) -> (Child, PathBuf) {
        (
            self.child.take().expect("helper child is present"),
            self.socket_path.take().expect("helper socket is present"),
        )
    }
}

impl Drop for FrameworkHelperLaunch {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(socket_path) = self.socket_path.as_ref() {
            let _ = fs::remove_file(socket_path);
        }
    }
}

impl FrameworkHelper {
    fn start(
        module_root: &Path,
        sdk_int: u32,
        generation: u64,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, ToolError> {
        let mut registry = HelperRegistry::new(sdk_int, generation)?;
        let run_directory = module_root.join("run");
        fs::create_dir_all(&run_directory)
            .map_err(|_| io_error("cannot create helper run directory"))?;
        fs::set_permissions(&run_directory, fs::Permissions::from_mode(0o700))
            .map_err(|_| io_error("cannot protect helper run directory"))?;
        let socket_path = run_directory.join(format!("framework-api{sdk_int}.sock"));
        if socket_path.exists() {
            let metadata = fs::symlink_metadata(&socket_path)
                .map_err(|_| io_error("cannot inspect stale helper socket"))?;
            if !metadata.file_type().is_socket() {
                return Err(io_error("helper socket path is not a socket"));
            }
            fs::remove_file(&socket_path)
                .map_err(|_| io_error("cannot remove stale helper socket"))?;
        }
        let listener =
            UnixListener::bind(&socket_path).map_err(|_| io_error("cannot bind helper socket"))?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))
            .map_err(|_| io_error("cannot protect helper socket"))?;
        listener
            .set_nonblocking(true)
            .map_err(|_| io_error("cannot bound helper accept"))?;
        let jar = registry.jar(module_root);
        let listener_fd = listener.as_raw_fd();
        let mut command = Command::new("/system/bin/app_process");
        command
            .env("CLASSPATH", &jar)
            .arg("/system/bin")
            .arg("com.harnessgeek.helper.HarnessGeekFrameworkHelper")
            .arg("3")
            .arg(sdk_int.to_string())
            .arg(generation.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(listener_fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(_) => {
                let _ = fs::remove_file(&socket_path);
                return Err(io_error("cannot launch framework helper"));
            }
        };
        drop(listener);
        let mut launch = FrameworkHelperLaunch {
            child: Some(child),
            socket_path: Some(socket_path),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            let socket_path = launch
                .socket_path
                .as_ref()
                .expect("helper socket is present");
            match UnixStream::connect(socket_path) {
                Ok(stream) => break stream,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                    ) =>
                {
                    if launch
                        .child
                        .as_mut()
                        .expect("helper child is present")
                        .try_wait()
                        .ok()
                        .flatten()
                        .is_some()
                        || Instant::now() >= deadline
                    {
                        return Err(io_error("framework helper did not accept"));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return Err(io_error("framework helper connection failed")),
            }
        };
        let uid =
            peer_uid(&stream).map_err(|_| io_error("cannot authenticate framework helper"))?;
        stream
            .set_read_timeout(Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))
            .map_err(|_| io_error("cannot bound framework helper hello"))?;
        let hello: HelperHello = receive_json(&mut stream)?;
        registry.accept_hello(uid, hello)?;
        let connection = Arc::new(HelperConnection::new(stream, changed)?);
        let (child, socket_path) = launch.finish();
        Ok(Self {
            child,
            connection,
            jar,
            socket_path,
        })
    }

    fn is_alive(&mut self) -> bool {
        !self.connection.is_broken() && self.child.try_wait().is_ok_and(|status| status.is_none())
    }
}

pub(crate) struct FrameworkProvider {
    module_root: PathBuf,
    sdk_int: u32,
    changed: Arc<dyn Fn() + Send + Sync>,
    state: Mutex<FrameworkSlot>,
}

struct FrameworkSlot {
    permitted: bool,
    generation: SourceGeneration,
    active: Option<ActiveFramework>,
}

struct ActiveFramework {
    helper: FrameworkHelper,
    uses: FrameworkUses,
    probes: [bool; 3],
}

#[derive(Default)]
struct FrameworkUses {
    in_flight: usize,
    last_completed: Option<Instant>,
}

impl FrameworkUses {
    fn begin(&mut self) {
        self.in_flight += 1;
        self.last_completed = None;
    }

    fn finish(&mut self, now: Instant) {
        self.in_flight -= 1;
        if self.in_flight == 0 {
            self.last_completed = Some(now);
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.last_completed
            .map(|completed| completed + HELPER_IDLE_PERIOD)
    }
}

pub(crate) struct FrameworkUse {
    provider: Arc<FrameworkProvider>,
    generation: u64,
    pub(crate) connection: Arc<HelperConnection>,
    pub(crate) jar: PathBuf,
}

impl FrameworkProvider {
    pub(crate) fn new(
        module_root: &Path,
        sdk_int: u32,
        permitted: bool,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            module_root: module_root.to_path_buf(),
            sdk_int,
            changed,
            state: Mutex::new(FrameworkSlot {
                permitted,
                generation: SourceGeneration::initial(),
                active: None,
            }),
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.state().active.is_some()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FrameworkSlot> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn acquire(
        self: &Arc<Self>,
        family: Option<HelperFamily>,
    ) -> Result<FrameworkUse, ToolError> {
        let usage = {
            let mut state = self.state();
            if !state.permitted {
                return Err(ToolError::new(
                    ErrorCode::CapabilityUnavailable,
                    "framework provider is unavailable",
                ));
            }
            if state
                .active
                .as_mut()
                .is_some_and(|active| !active.helper.is_alive())
            {
                state.active = None;
            }
            if state.active.is_none() {
                if !framework_boot_completed() {
                    return Err(ToolError::new(
                        ErrorCode::CapabilityUnavailable,
                        "Android framework has not completed boot",
                    ));
                }
                let generation = state.generation.advance()?;
                let helper = FrameworkHelper::start(
                    &self.module_root,
                    self.sdk_int,
                    generation,
                    Arc::clone(&self.changed),
                )?;
                state.active = Some(ActiveFramework {
                    helper,
                    uses: FrameworkUses::default(),
                    probes: [false; 3],
                });
            }
            let generation = state.generation.current();
            let active = state.active.as_mut().expect("framework helper started");
            active.uses.begin();
            FrameworkUse {
                provider: Arc::clone(self),
                generation,
                connection: Arc::clone(&active.helper.connection),
                jar: active.helper.jar.clone(),
            }
        };
        if let Some(family) = family {
            usage.probe(family)?;
        }
        Ok(usage)
    }

    pub(crate) fn idle_deadline(&self) -> Option<Instant> {
        self.state().active.as_ref()?.uses.deadline()
    }

    pub(crate) fn maintain(&self, permitted: bool) {
        let mut state = self.state();
        state.permitted = permitted;
        if state.active.as_mut().is_some_and(|active| {
            (!permitted && active.uses.in_flight == 0)
                || !active.helper.is_alive()
                || active
                    .uses
                    .deadline()
                    .is_some_and(|deadline| deadline <= Instant::now())
        }) {
            state.active = None;
        }
    }

    pub(crate) fn stop(&self) {
        let mut state = self.state();
        state.permitted = false;
        state.active = None;
    }
}

impl FrameworkUse {
    fn probe(&self, family: HelperFamily) -> Result<(), ToolError> {
        {
            let mut state = self.provider.state();
            let active = Self::active(&mut state, self.generation).ok_or_else(|| {
                ToolError::new(
                    ErrorCode::StaleAuthority,
                    "framework helper generation has ended",
                )
            })?;
            if active.probes[family.index()] {
                return Ok(());
            }
        }
        match family {
            HelperFamily::Launch => self
                .connection
                .request(&serde_json::json!({"operation": "probe_launch"}))?,
            HelperFamily::Notifications => self
                .connection
                .request(&serde_json::json!({"operation": "probe_notifications"}))?,
            HelperFamily::Clipboard => {
                run_clipboard_child(&self.jar, "probe", &serde_json::json!({}))?
            }
        };
        let mut state = self.provider.state();
        if let Some(active) = Self::active(&mut state, self.generation) {
            active.probes[family.index()] = true;
        }
        Ok(())
    }

    fn active(state: &mut FrameworkSlot, generation: u64) -> Option<&mut ActiveFramework> {
        (state.generation.current() == generation).then_some(())?;
        state.active.as_mut()
    }

    pub(crate) fn denied(&self, family: HelperFamily) {
        if let Some(active) = Self::active(&mut self.provider.state(), self.generation) {
            active.probes[family.index()] = false;
        }
    }
}

impl Drop for FrameworkUse {
    fn drop(&mut self) {
        if let Some(active) = Self::active(&mut self.provider.state(), self.generation) {
            active.uses.finish(Instant::now());
        }
        (self.provider.changed)();
    }
}

impl Drop for FrameworkHelper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.socket_path);
    }
}

const fn io_error(reason: &'static str) -> ToolError {
    ToolError::new(ErrorCode::IoError, reason)
}

#[cfg(test)]
mod framework_lifecycle_tests {
    use super::*;

    #[test]
    fn idle_period_starts_after_the_last_concurrent_use_finishes() {
        let mut uses = FrameworkUses::default();
        let start = Instant::now();
        uses.begin();
        uses.begin();
        uses.finish(start + Duration::from_secs(29));
        assert_eq!(uses.deadline(), None);
        uses.finish(start + Duration::from_secs(35));
        assert_eq!(uses.deadline(), Some(start + Duration::from_secs(65)));
        uses.begin();
        assert_eq!(uses.deadline(), None);
    }
}
