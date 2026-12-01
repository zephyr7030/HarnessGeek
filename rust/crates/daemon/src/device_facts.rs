//! What the agent's prompt says about this device (agent.md §2.1), read as root.

use crate::magisk_host::fixed_property;
use agent::host::{DeviceFacts, DevicePort, TurnDeviceFacts};
use std::{fs, path::Path};

pub struct AndroidDevice;

impl DevicePort for AndroidDevice {
    fn fixed(&self) -> DeviceFacts {
        let property = |name: &str| fixed_property(name).unwrap_or_default();
        DeviceFacts {
            device: format!(
                "{} {}",
                property("ro.product.manufacturer"),
                property("ro.product.model")
            )
            .trim()
            .to_owned(),
            android: format!(
                "{} (SDK {})",
                property("ro.build.version.release"),
                property("ro.build.version.sdk")
            ),
            root_manager: root_manager().to_owned(),
            timezone: timezone(),
        }
    }

    fn turn(&self) -> TurnDeviceFacts {
        let now = chrono::Utc::now();
        let time = match timezone().parse::<chrono_tz::Tz>() {
            Ok(zone) => now
                .with_timezone(&zone)
                .format("%Y-%m-%d %H:%M %:z")
                .to_string(),
            Err(_) => now.format("%Y-%m-%d %H:%M UTC").to_string(),
        };
        TurnDeviceFacts {
            time,
            foreground_app: None,
            battery: battery(),
            free_data: free_space(Path::new("/data")),
            network: network(),
        }
    }
}

fn root_manager() -> &'static str {
    if Path::new("/data/adb/ksu").is_dir() {
        "KernelSU"
    } else if Path::new("/data/adb/ap").is_dir() {
        "APatch"
    } else if Path::new("/data/adb/magisk").is_dir() {
        "Magisk"
    } else {
        "unknown"
    }
}

fn timezone() -> String {
    fixed_property("persist.sys.timezone").unwrap_or_else(|_| "UTC".to_owned())
}

fn battery() -> Option<String> {
    let read = |name: &str| {
        fs::read_to_string(Path::new("/sys/class/power_supply/battery").join(name))
            .ok()
            .map(|value| value.trim().to_owned())
    };
    let capacity = read("capacity")?;
    Some(match read("status").as_deref() {
        Some("Charging" | "Full") => format!("{capacity}%, charging"),
        _ => format!("{capacity}%"),
    })
}

fn free_space(path: &Path) -> Option<String> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let bytes = stat.f_bavail.saturating_mul(stat.f_frsize);
    Some(format!("{:.1} GB", bytes as f64 / 1_000_000_000.0))
}

/// The kinds of interfaces that are up: Wi-Fi, mobile data, or none.
fn network() -> Option<String> {
    let mut wifi = false;
    let mut mobile = false;
    for entry in fs::read_dir("/sys/class/net").ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let up = fs::read_to_string(entry.path().join("operstate"))
            .is_ok_and(|state| state.trim() == "up");
        if up && name.starts_with("wlan") {
            wifi = true;
        }
        if up && (name.starts_with("rmnet") || name.starts_with("ccmni")) {
            mobile = true;
        }
    }
    Some(
        match (wifi, mobile) {
            (true, true) => "Wi-Fi and mobile data",
            (true, false) => "Wi-Fi",
            (false, true) => "mobile data",
            (false, false) => "no Wi-Fi or mobile data",
        }
        .to_owned(),
    )
}
