#![deny(unsafe_op_in_unsafe_fn)]

use tools::error::{ErrorCode, ToolError};

macro_rules! string_enum {
    ($name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
        pub enum $name { $(#[serde(rename = $value)] $variant),+ }
    };
}

use serde::{Deserialize, Serialize};

pub mod agent;
pub mod host;
pub mod id;
pub mod platform;

#[cfg(unix)]
mod android;
#[cfg(unix)]
mod guard;
#[path = "platform/tls.rs"]
mod tls;
pub mod tools;
#[cfg(any(unix, test))]
#[path = "tools/visual/screen.rs"]
mod screen;

pub use host::link::LINK_PROTOCOL_VERSION as PROTOCOL_VERSION;

string_enum!(CapabilityState { Available=>"available", Unavailable=>"unavailable", Unknown=>"unknown" });

/// The product versionCode this daemon was built as, `major * 1_000_000 + minor * 1_000 + patch`
/// of the crate version. The build requires that version to equal the one `gradle.properties`
/// stamps into the APK and `module.prop`, so the three can only disagree across builds.
pub const VERSION_CODE: u64 = parse_version_part(env!("CARGO_PKG_VERSION_MAJOR")) * 1_000_000
    + parse_version_part(env!("CARGO_PKG_VERSION_MINOR")) * 1_000
    + parse_version_part(env!("CARGO_PKG_VERSION_PATCH"));

#[cfg(unix)]
const fn build_identity() -> ModuleIdentity {
    if cfg!(feature = "debug-module") {
        ModuleIdentity::debug()
    } else {
        ModuleIdentity::stable()
    }
}

/// The answer to one frontend request, made by `answer`. A request whose handler panics is still
/// answered, with an internal error: the App waits on every request it sends while the link
/// lasts, so a panic that answered nothing would leave it waiting.
pub fn answer_request(answer: impl FnOnce() -> serde_json::Value) -> serde_json::Value {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(answer)).unwrap_or_else(|_| {
        serde_json::json!({"error": {
            "code": ErrorCode::InternalError,
            "reason": "the backend failed while handling this request",
        }})
    })
}

const fn parse_version_part(part: &str) -> u64 {
    let bytes = part.as_bytes();
    assert!(!bytes.is_empty(), "version part is empty");
    let mut value = 0_u64;
    let mut index = 0;
    while index < bytes.len() {
        assert!(
            bytes[index].is_ascii_digit(),
            "version part is not a number"
        );
        value = value * 10 + (bytes[index] - b'0') as u64;
        index += 1;
    }
    value
}

/// The three independently probed helper families of S-MAGISK-005.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HelperFamily {
    Launch,
    Clipboard,
    Notifications,
}

impl HelperFamily {
    pub const ALL: [Self; 3] = [Self::Launch, Self::Clipboard, Self::Notifications];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Launch => "magisk.launch",
            Self::Clipboard => "magisk.clipboard",
            Self::Notifications => "magisk.notifications",
        }
    }

    const fn probe_failure(self) -> &'static str {
        match self {
            Self::Launch => "LAUNCH_PROBE_FAILED",
            Self::Clipboard => "CLIPBOARD_PROBE_FAILED",
            Self::Notifications => "NOTIFICATION_PROBE_FAILED",
        }
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Launch => 0,
            Self::Clipboard => 1,
            Self::Notifications => 2,
        }
    }
}

/// The families' probe facts after one refresh of a live helper. A denied operation is that
/// operation's own answer: the family's probe, run again at once, alone decides whether the
/// family is lost. A failed family is probed again when `retry_failed`, so it recovers while the
/// helper lives.
pub fn reprobe_families(
    current: [bool; 3],
    denied: impl Fn(HelperFamily) -> bool,
    retry_failed: bool,
    mut probe: impl FnMut(HelperFamily) -> bool,
) -> [bool; 3] {
    HelperFamily::ALL.map(|family| {
        let succeeded = current[family.index()];
        if denied(family) || (retry_failed && !succeeded) {
            probe(family)
        } else {
            succeeded
        }
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HelperFamilyFact {
    pub family: HelperFamily,
    pub state: CapabilityState,
    pub reason: Option<&'static str>,
}

/// Projects each family from its own probe fact only; a failed family never changes a sibling.
/// Helper loss alone withdraws every family.
pub fn helper_family_facts(
    helper_ready: bool,
    probe_succeeded: impl Fn(HelperFamily) -> bool,
) -> [HelperFamilyFact; 3] {
    HelperFamily::ALL.map(|family| {
        let reason = if !helper_ready {
            Some("HELPER_UNAVAILABLE")
        } else if !probe_succeeded(family) {
            Some(family.probe_failure())
        } else {
            None
        };
        HelperFamilyFact {
            family,
            state: if reason.is_none() {
                CapabilityState::Available
            } else {
                CapabilityState::Unavailable
            },
            reason,
        }
    })
}
/// The bound on one IPC frame; a frontend reply carries at most one bounded public result.
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub use common::ModuleIdentity;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleObservation {
    pub stable_present: bool,
    pub debug_present: bool,
    pub enabled: bool,
    pub module_version_code: u64,
    pub daemon_version_code: u64,
}

impl ModuleObservation {
    pub fn readiness(
        &self,
        identity: &ModuleIdentity,
        expected_version_code: u64,
    ) -> Result<(), ToolError> {
        self.presence(identity)?;
        if self.module_version_code != expected_version_code
            || self.daemon_version_code != expected_version_code
        {
            return Err(ToolError::new(
                ErrorCode::ProtocolIncompatible,
                "Magisk backend version is incompatible",
            ));
        }
        Ok(())
    }

    /// Whether this daemon's module is installed, enabled and alone. Unlike [Self::readiness]
    /// it ignores versions, which are checked once at start (architecture.md §6): an update
    /// installed while the daemon runs applies after the reboot.
    pub fn presence(&self, identity: &ModuleIdentity) -> Result<(), ToolError> {
        if self.stable_present && self.debug_present {
            return Err(ToolError::new(
                ErrorCode::CapabilityUnavailable,
                "stable and debug modules conflict",
            ));
        }
        let present = if identity.module_id == ModuleIdentity::stable().module_id {
            self.stable_present
        } else {
            self.debug_present
        };
        if !present || !self.enabled {
            return Err(ToolError::new(
                ErrorCode::CapabilityUnavailable,
                "Magisk backend is not ready",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceGeneration(u64);

impl SourceGeneration {
    pub const fn initial() -> Self {
        Self(1)
    }

    pub const fn current(self) -> u64 {
        self.0
    }

    pub fn advance(&mut self) -> Result<u64, ToolError> {
        self.0 = self.0.checked_add(1).ok_or_else(|| {
            ToolError::new(ErrorCode::ResourceLimit, "capability generation exhausted")
        })?;
        Ok(self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperHello {
    pub protocol_version: u32,
    pub sdk_int: u32,
    pub helper_generation: u64,
}

/// The module's framework helper jar for this device's API level.
pub fn framework_jar(module_root: &std::path::Path, sdk_int: u32) -> std::path::PathBuf {
    module_root
        .join("framework")
        .join(format!("harnessgeek-framework-api{sdk_int}.jar"))
}

pub struct HelperRegistry {
    sdk_int: u32,
    expected_generation: u64,
    generation: Option<u64>,
}

impl HelperRegistry {
    pub fn new(sdk_int: u32, expected_generation: u64) -> Result<Self, ToolError> {
        if !(33..=37).contains(&sdk_int) {
            return Err(ToolError::new(
                ErrorCode::CapabilityUnavailable,
                "device SDK has no fixed framework helper",
            ));
        }
        if expected_generation == 0 {
            return Err(ToolError::invalid("invalid framework helper generation"));
        }
        Ok(Self {
            sdk_int,
            expected_generation,
            generation: None,
        })
    }

    pub fn jar(&self, module_root: &std::path::Path) -> std::path::PathBuf {
        framework_jar(module_root, self.sdk_int)
    }

    pub fn accept_hello(&mut self, peer_uid: u32, hello: HelperHello) -> Result<(), ToolError> {
        if peer_uid != 0
            || hello.protocol_version != PROTOCOL_VERSION
            || hello.sdk_int != self.sdk_int
            || hello.helper_generation != self.expected_generation
        {
            return Err(ToolError::new(
                ErrorCode::PermissionDenied,
                "framework helper authentication failed",
            ));
        }
        self.generation = Some(hello.helper_generation);
        Ok(())
    }

    pub const fn framework_state(&self) -> CapabilityState {
        if self.generation.is_some() {
            CapabilityState::Available
        } else {
            CapabilityState::Unavailable
        }
    }

    pub fn disconnected(&mut self) {
        self.generation = None;
    }
}

pub mod network;

#[cfg(unix)]
pub mod unix_transport;

#[cfg(unix)]
pub mod frontend;

#[cfg(unix)]
mod content;

#[cfg(unix)]
mod magisk_host;

#[cfg(unix)]
mod recycle;

#[cfg(any(unix, test))]
mod apk_cert;

#[cfg(unix)]
mod update;

#[cfg(unix)]
mod device_facts;

#[cfg(unix)]
mod automation_wake;

mod wake_lock;

#[cfg(unix)]
mod session_notifications;

#[cfg(unix)]
mod reverse_frontend;

#[cfg(unix)]
pub mod process;

/// Checks `cwd` before starting the command guard, so a missing or non-directory working
/// directory does not surface as a guard launch failure.
pub fn validate_working_directory(cwd: &std::path::Path) -> Result<(), ToolError> {
    match std::fs::metadata(cwd) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(ToolError {
            code: ErrorCode::InvalidArgument,
            reason: "working directory is not a directory",
            os_error: None,
            peer_reason: Some(format!("working directory is not a directory: {}", cwd.display())),
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(ToolError {
            code: ErrorCode::NotFound,
            reason: "working directory does not exist",
            os_error: error.raw_os_error(),
            peer_reason: Some(format!("working directory does not exist: {}", cwd.display())),
        }),
        Err(error) => Err(ToolError {
            peer_reason: Some(format!(
                "cannot access working directory {}: {error}",
                cwd.display()
            )),
            ..ToolError::os(
                ErrorCode::ExecutionFailed,
                "cannot access working directory",
                &error,
            )
        }),
    }
}

#[cfg(test)]
mod b7_tests {
    use super::validate_working_directory;
    use crate::tools::error::ErrorCode;
    use std::path::PathBuf;

    #[test]
    fn b7_missing_or_file_working_directory_reports_clear_error_with_path() {
        let missing = std::env::temp_dir().join("harnessgeek-b7-nonexistent-dir-999999");
        let _ = std::fs::remove_dir_all(&missing);
        let err = validate_working_directory(&missing).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(err.reason, "working directory does not exist");
        let detail = err.peer_reason.unwrap();
        assert!(detail.contains("working directory does not exist:"), "{detail}");
        assert!(detail.contains(&missing.display().to_string()), "{detail}");

        let base = std::env::temp_dir().join(format!(
            "harnessgeek-b7-file-{}",
            std::process::id()
        ));
        std::fs::write(&base, b"x").unwrap();
        let file_err = validate_working_directory(&PathBuf::from(&base)).unwrap_err();
        let _ = std::fs::remove_file(&base);
        assert_eq!(file_err.code, ErrorCode::InvalidArgument);
        assert!(
            file_err
                .peer_reason
                .as_deref()
                .unwrap_or_default()
                .contains(&base.display().to_string())
        );

        assert!(validate_working_directory(&std::env::temp_dir()).is_ok());
    }
}

/// Explains a helper `NOT_FOUND` on `android.launch` by naming the missing package or component.
pub fn explain_launch_error(
    input: &crate::tools::android_types::AndroidLaunchInput,
    error: ToolError,
) -> ToolError {
    if error.code != ErrorCode::NotFound {
        return error;
    }
    match input {
        crate::tools::android_types::AndroidLaunchInput::Package { package_name } => ToolError {
            code: ErrorCode::NotFound,
            reason: "package is not installed or has no launchable activity",
            os_error: error.os_error,
            peer_reason: Some(format!("package is not installed: {package_name}")),
        },
        crate::tools::android_types::AndroidLaunchInput::Component {
            package_name,
            class_name,
        } => ToolError {
            code: ErrorCode::NotFound,
            reason: "package or activity is not installed",
            os_error: error.os_error,
            peer_reason: Some(format!(
                "package or activity is not installed: {package_name}/{class_name}"
            )),
        },
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn timestamp_ms(
    due: std::time::SystemTime,
    interval: std::time::Duration,
) -> Option<i64> {
    let nanos = due
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    i64::try_from(nanos.div_ceil(interval.as_nanos()) * interval.as_millis()).ok()
}

/// Computes the handoff `maintenance_due` timestamp for supervisor: only real maintenance work
/// such as screenshot/output expiry belongs here; the idle-exit grace wait stays inside daemon
/// so the wake alarm never wakes a sleeping phone just to let daemon exit (V4).
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn maintenance_due_ms(
    expiry: Option<std::time::SystemTime>,
    alarm_available: bool,
) -> Option<i64> {
    if !alarm_available {
        return None;
    }
    expiry.and_then(|due| timestamp_ms(due, std::time::Duration::from_millis(1)))
}

#[cfg(test)]
mod v4_tests {
    use super::maintenance_due_ms;
    use std::time::{Duration, SystemTime};

    #[test]
    fn v4_maintenance_due_excludes_exit_wait_and_tracks_only_expiry() {
        let expiry = SystemTime::UNIX_EPOCH + Duration::from_millis(12_345);
        assert_eq!(maintenance_due_ms(None, true), None);
        assert_eq!(maintenance_due_ms(Some(expiry), false), None);
        assert_eq!(maintenance_due_ms(Some(expiry), true), Some(12_345));
    }
}

#[cfg(test)]
mod b8_tests {
    use super::explain_launch_error;
    use crate::tools::android_types::AndroidLaunchInput;
    use crate::tools::error::ErrorCode;
    use crate::tools::error::ToolError;

    #[test]
    fn b8_missing_package_launch_reports_uninstalled_and_package_name() {
        let generic = ToolError::new(ErrorCode::NotFound, "framework helper operation failed");
        let pkg = explain_launch_error(
            &AndroidLaunchInput::Package {
                package_name: "com.example.missing".to_owned(),
            },
            generic.clone(),
        );
        assert_eq!(pkg.code, ErrorCode::NotFound);
        assert!(pkg.reason.contains("not installed"), "{}", pkg.reason);
        assert_eq!(
            pkg.peer_reason.as_deref(),
            Some("package is not installed: com.example.missing")
        );

        let comp = explain_launch_error(
            &AndroidLaunchInput::Component {
                package_name: "com.example.missing".to_owned(),
                class_name: ".MainActivity".to_owned(),
            },
            generic,
        );
        assert_eq!(comp.code, ErrorCode::NotFound);
        assert!(
            comp.peer_reason
                .as_deref()
                .unwrap_or_default()
                .contains("com.example.missing/.MainActivity")
        );

        let denied = explain_launch_error(
            &AndroidLaunchInput::Package {
                package_name: "com.example.denied".to_owned(),
            },
            ToolError::new(ErrorCode::PermissionDenied, "framework helper operation failed"),
        );
        assert_eq!(denied.code, ErrorCode::PermissionDenied);
        assert_eq!(denied.reason, "framework helper operation failed");
    }
}
