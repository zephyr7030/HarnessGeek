//! In-App update (architecture.md §9.1). A module whose `module.prop` names an `updateJson` reads
//! it when the App asks, at most once an hour; when the user chooses to update, it downloads the
//! release, verifies it, and once nothing else runs hands it to the module's `update.sh`, which has
//! the root manager install it and brings it live without a reboot.

use super::apk_cert;
use crate::error::ToolError;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MANIFEST_BYTES: usize = 64 << 10;
const MAX_UPDATE_BYTES: u64 = 256 << 20;
/// Download progress reaches the App at most this often.
const PROGRESS_STEP: Duration = Duration::from_millis(250);
const ZIP: &str = "update.zip";
const PART: &str = "update.zip.part";
const APK: &str = "frontend.apk";
const RESULT: &str = "result";
const LOG: &str = "apply.log";

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    version: String,
    version_code: u64,
    zip_url: String,
    sha256: String,
    #[serde(default)]
    changelog: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Idle,
    Checking,
    Available,
    Downloading,
    /// Verified; installs once nothing else runs, or at once when the user said so.
    Ready,
    Installing,
    Failed,
}

impl Phase {
    const fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::Available => "available",
            Self::Downloading => "downloading",
            Self::Ready => "ready",
            Self::Installing => "installing",
            Self::Failed => "failed",
        }
    }
}

struct State {
    phase: Phase,
    latest: Option<Release>,
    checked_at: Option<Instant>,
    received: u64,
    total: Option<u64>,
    now: bool,
    error: Option<String>,
    /// Counts changes, so the App can tell an answer that crossed a later event as older.
    revision: u64,
}

pub(crate) struct Updater {
    /// Tells this daemon's states from a previous one's, whose revisions started again.
    instance: String,
    source: Option<String>,
    module_id: &'static str,
    module_root: PathBuf,
    dir: PathBuf,
    state: Mutex<State>,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Updater {
    /// What an update script left from the previous run is taken over here: a failure shows,
    /// leftovers go.
    pub(crate) fn new(
        module_root: &Path,
        base: &Path,
        module_id: &'static str,
        changed: Box<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        let dir = base.join("update");
        let failure = fs::read_to_string(dir.join(RESULT))
            .ok()
            .and_then(|result| result.trim().strip_prefix("failed: ").map(str::to_owned));
        for leftover in [RESULT, ZIP, PART, APK] {
            let _ = fs::remove_file(dir.join(leftover));
        }
        Arc::new(Self {
            instance: uuid::Uuid::new_v4().simple().to_string(),
            source: update_source(&module_root.join("module.prop")),
            module_id,
            module_root: module_root.to_path_buf(),
            dir,
            state: Mutex::new(State {
                phase: if failure.is_some() { Phase::Failed } else { Phase::Idle },
                latest: None,
                checked_at: None,
                received: 0,
                total: None,
                now: false,
                error: failure,
                revision: 0,
            }),
            changed,
        })
    }

    pub(crate) fn status(&self) -> Value {
        let state = self.state();
        json!({
            "instance": self.instance,
            "revision": state.revision,
            "supported": self.source.is_some(),
            "current": env!("CARGO_PKG_VERSION"),
            "phase": state.phase.name(),
            "latest": state.latest.as_ref().map(|release| json!({
                "version": release.version,
                "version_code": release.version_code,
                "changelog": release.changelog,
            })),
            "received": state.received,
            "total": state.total,
            "now": state.now,
            "error": state.error,
        })
    }

    /// Work the daemon must stay up and awake for.
    pub(crate) fn busy(&self) -> bool {
        matches!(self.state().phase, Phase::Checking | Phase::Downloading | Phase::Ready | Phase::Installing)
    }

    /// Reads the release manifest unless it was read within the hour; `force` reads it anyway.
    pub(crate) fn check(self: &Arc<Self>, force: bool) {
        let Some(source) = self.source.clone() else {
            return;
        };
        {
            let mut state = self.state();
            let recent = state.checked_at.is_some_and(|at| at.elapsed() < CHECK_INTERVAL);
            if matches!(state.phase, Phase::Checking | Phase::Downloading | Phase::Ready | Phase::Installing)
                || (!force && (recent || state.phase == Phase::Failed))
            {
                return;
            }
            state.phase = Phase::Checking;
            state.error = None;
            state.now = false;
        }
        self.notify();
        let updater = Arc::clone(self);
        thread::spawn(move || {
            let checked = block_on(fetch_release(&source));
            let mut state = updater.state();
            state.checked_at = Some(Instant::now());
            match checked {
                Ok(release) if release.version_code > crate::VERSION_CODE => {
                    state.latest = Some(release);
                    state.phase = Phase::Available;
                }
                Ok(_) => {
                    state.latest = None;
                    state.phase = Phase::Idle;
                }
                Err(error) => {
                    state.phase = Phase::Failed;
                    state.error = Some(error);
                }
            }
            drop(state);
            updater.notify();
        });
    }

    /// The user chose to update: download and verify, then install when nothing else runs, or
    /// at once with `now`.
    pub(crate) fn install(self: &Arc<Self>, now: bool) -> Result<(), ToolError> {
        let release = {
            let mut state = self.state();
            let release = state.latest.clone().ok_or(ToolError::invalid("there is no update to install"))?;
            state.now |= now;
            match state.phase {
                Phase::Available | Phase::Failed => {
                    state.phase = Phase::Downloading;
                    state.error = None;
                    state.received = 0;
                    state.total = None;
                    Some(release)
                }
                Phase::Downloading | Phase::Ready | Phase::Installing => None,
                Phase::Idle | Phase::Checking => {
                    return Err(ToolError::invalid("there is no update to install"));
                }
            }
        };
        self.notify();
        if let Some(release) = release {
            let updater = Arc::clone(self);
            thread::spawn(move || {
                let fetched = match catch_unwind(AssertUnwindSafe(|| {
                    block_on(updater.download(&release)).and_then(|()| updater.verify(&release))
                })) {
                    Ok(result) => result,
                    Err(_) => Err("the update verification crashed unexpectedly".to_owned()),
                };
                let mut state = updater.state();
                match fetched {
                    Ok(()) => state.phase = Phase::Ready,
                    Err(error) => {
                        let _ = fs::remove_file(updater.dir.join(PART));
                        let _ = fs::remove_file(updater.dir.join(ZIP));
                        state.phase = Phase::Failed;
                        state.error = Some(error);
                        state.now = false;
                    }
                }
                drop(state);
                updater.notify();
            });
        }
        Ok(())
    }

    /// Starts `update.sh` when a verified update is ready and nothing else runs, or the user
    /// asked for it now. The script outlives this daemon, which it stops.
    pub(crate) fn apply_if_due(self: &Arc<Self>, others_idle: bool, relaunch: bool) {
        {
            let mut state = self.state();
            if state.phase != Phase::Ready || !(others_idle || state.now) {
                return;
            }
            state.phase = Phase::Installing;
        }
        self.notify();
        if let Err(error) = self.spawn_script(relaunch) {
            self.fail(error);
        }
    }

    fn spawn_script(self: &Arc<Self>, relaunch: bool) -> Result<(), String> {
        let log = File::create(self.dir.join(LOG)).map_err(|error| format!("cannot write the update log: {error}"))?;
        let errors = log.try_clone().map_err(|error| format!("cannot write the update log: {error}"))?;
        let mut command = Command::new("/system/bin/sh");
        command
            .arg(self.module_root.join("update.sh"))
            .arg(self.dir.join(ZIP))
            .arg(if relaunch { "1" } else { "0" })
            .arg(self.dir.join(RESULT))
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(errors);
        // Its own session, so stopping this daemon leaves it running.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|error| format!("cannot start the update: {error}"))?;
        let updater = Arc::clone(self);
        thread::spawn(move || {
            // Success stops this daemon before the script ends; an end seen here is a failure.
            let status = child.wait();
            if !status.as_ref().is_ok_and(|status| status.success()) {
                let reason = fs::read_to_string(updater.dir.join(RESULT))
                    .ok()
                    .and_then(|result| result.trim().strip_prefix("failed: ").map(str::to_owned))
                    .unwrap_or_else(|| "the update script failed".to_owned());
                let _ = fs::remove_file(updater.dir.join(RESULT));
                updater.fail(reason);
            }
        });
        Ok(())
    }

    fn fail(&self, error: String) {
        {
            let mut state = self.state();
            state.phase = Phase::Failed;
            state.error = Some(error);
            state.now = false;
        }
        self.notify();
    }

    async fn download(&self, release: &Release) -> Result<(), String> {
        fs::create_dir_all(&self.dir)
            .and_then(|()| fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700)))
            .map_err(|error| format!("cannot prepare the update directory: {error}"))?;
        let client = client()?;
        let mut response = client
            .get(&release.zip_url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| format!("cannot download the update: {error}"))?;
        let total = response.content_length();
        if total.is_some_and(|total| total > MAX_UPDATE_BYTES) {
            return Err("the update is too large".to_owned());
        }
        self.state().total = total;
        let part = self.dir.join(PART);
        let mut file = File::create(&part).map_err(|error| format!("cannot save the update: {error}"))?;
        let mut hasher = Sha256::new();
        let mut received = 0u64;
        let mut reported = Instant::now();
        while let Some(chunk) =
            response.chunk().await.map_err(|error| format!("cannot download the update: {error}"))?
        {
            received += chunk.len() as u64;
            if received > MAX_UPDATE_BYTES {
                return Err("the update is too large".to_owned());
            }
            hasher.update(&chunk);
            file.write_all(&chunk).map_err(|error| format!("cannot save the update: {error}"))?;
            if reported.elapsed() >= PROGRESS_STEP {
                reported = Instant::now();
                self.state().received = received;
                self.notify();
            }
        }
        file.sync_all().map_err(|error| format!("cannot save the update: {error}"))?;
        self.state().received = received;
        if hex(&hasher.finalize()) != release.sha256.to_ascii_lowercase() {
            let _ = fs::remove_file(&part);
            return Err("the download does not match the release's SHA-256".to_owned());
        }
        fs::rename(&part, self.dir.join(ZIP)).map_err(|error| format!("cannot save the update: {error}"))
    }

    /// The zip is this module at the announced, newer version, and carries an App signed as the
    /// installed one.
    fn verify(&self, release: &Release) -> Result<(), String> {
        let file = File::open(self.dir.join(ZIP)).map_err(|error| format!("cannot open the update: {error}"))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|_| "the update is not a ZIP archive".to_owned())?;
        let property = {
            let entry = archive.by_name("module.prop").map_err(|_| "the update has no module.prop".to_owned())?;
            let mut bytes = Vec::new();
            entry
                .take(MAX_MANIFEST_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "the update's module.prop is unreadable".to_owned())?;
            if bytes.len() > MAX_MANIFEST_BYTES {
                return Err("the update's module.prop is too large".to_owned());
            }
            String::from_utf8(bytes).map_err(|_| "the update's module.prop is unreadable".to_owned())?
        };
        let field =
            |key: &str| property.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).map(str::trim);
        if field("id") != Some(self.module_id) {
            return Err("the update is for another module".to_owned());
        }
        let version_code = field("versionCode").and_then(|code| code.parse::<u64>().ok());
        if version_code != Some(release.version_code) || release.version_code <= crate::VERSION_CODE {
            return Err("the update's version does not match the release".to_owned());
        }
        let apk = self.dir.join(APK);
        let extracted = (|| {
            let entry = archive.by_name("frontend.apk").map_err(|_| "the update carries no App".to_owned())?;
            let mut out = File::create(&apk).map_err(|error| format!("cannot unpack the App: {error}"))?;
            let copied = io::copy(&mut entry.take(MAX_UPDATE_BYTES + 1), &mut out)
                .map_err(|error| format!("cannot unpack the App: {error}"))?;
            if copied > MAX_UPDATE_BYTES {
                return Err("the update's App is too large".to_owned());
            }
            apk_cert::signer_digest(&apk)
        })();
        let _ = fs::remove_file(&apk);
        if extracted? != apk_cert::signer_digest(&self.installed_apk()?)? {
            return Err("the update's App is signed by another key than the installed one".to_owned());
        }
        Ok(())
    }

    fn installed_apk(&self) -> Result<PathBuf, String> {
        let package = fs::read_to_string(self.module_root.join("frontend.package"))
            .map_err(|_| "the module names no App".to_owned())?;
        let output = Command::new("/system/bin/pm")
            .args(["path", package.trim()])
            .output()
            .map_err(|error| format!("cannot find the installed App: {error}"))?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("package:").filter(|path| path.ends_with("/base.apk")))
            .map(PathBuf::from)
            .ok_or_else(|| "the App is not installed".to_owned())
    }

    fn notify(&self) {
        self.state().revision += 1;
        (self.changed)();
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The `updateJson` of a module.prop, when its address is one the updater may use.
fn update_source(property: &Path) -> Option<String> {
    fs::read_to_string(property)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("updateJson="))
        .map(str::trim)
        .filter(|url| allowed_url(url))
        .map(str::to_owned)
}

/// Releases come over HTTPS; a debug build also takes a server on the phone itself, for testing.
fn allowed_url(url: &str) -> bool {
    url.starts_with("https://") || (cfg!(feature = "debug-module") && url.starts_with("http://127.0.0.1:"))
}

async fn fetch_release(source: &str) -> Result<Release, String> {
    let client = client()?;
    let body = tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut response = client
            .get(source)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| format!("cannot check for updates: {error}"))?;
        if response.content_length().is_some_and(|len| len > MAX_MANIFEST_BYTES as u64) {
            return Err("the update manifest is too large".to_owned());
        }
        let mut body = Vec::new();
        while let Some(chunk) =
            response.chunk().await.map_err(|error| format!("cannot check for updates: {error}"))?
        {
            if body.len().saturating_add(chunk.len()) > MAX_MANIFEST_BYTES {
                return Err("the update manifest is too large".to_owned());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    })
    .await
    .map_err(|_| "checking for updates timed out".to_owned())??;
    let release: Release = serde_json::from_slice(&body).map_err(|_| "the update manifest is invalid".to_owned())?;
    if !allowed_url(&release.zip_url)
        || !release.changelog.as_deref().is_none_or(allowed_url)
        || release.sha256.len() != 64
        || !release.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("the update manifest is invalid".to_owned());
    }
    Ok(release)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .use_preconfigured_tls(crate::tls::client_config())
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if !allowed_url(attempt.url().as_str()) {
                attempt.error("redirect target is not an allowed HTTPS URL")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|error| format!("cannot start the HTTP client: {error}"))
}

/// Each check and download runs on a thread of its own, with a runtime of its own.
fn block_on<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start the update: {error}"))?
        .block_on(work)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
