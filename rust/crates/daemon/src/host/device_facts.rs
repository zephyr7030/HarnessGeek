//! What the agent's prompt says about this device (agent.md §2.1), read as root.

use crate::platform::helper::fixed_property;
use crate::agent::host::{DeviceFacts, DevicePort, TurnDeviceFacts};
use std::{fs, path::Path, process::Command};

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
            system: system_build(|name| fixed_property(name).ok()),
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
        let window = Command::new("/system/bin/dumpsys")
            .args(["-t", "2", "window"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default();
        let (foreground_app, screen) = window_state(&window);
        TurnDeviceFacts {
            time,
            foreground_app,
            screen,
            battery: battery(),
            free_data: free_space(Path::new("/data")),
            network: network(),
        }
    }
}

/// The system build by the property its maker sets; a maker's name alone (OnePlus) does not
/// say whether the phone runs its own system or another (LineageOS).
fn system_build(property: impl Fn(&str) -> Option<String>) -> String {
    const SYSTEMS: [(&str, &str); 7] = [
        ("ro.lineage.version", "LineageOS"),
        ("ro.oxygen.version", "OxygenOS"),
        ("ro.build.version.oplusrom", "ColorOS"),
        ("ro.mi.os.version.name", "HyperOS"),
        ("ro.miui.ui.version.name", "MIUI"),
        ("ro.build.version.oneui", "One UI"),
        ("ro.build.version.emui", "EMUI"),
    ];
    SYSTEMS
        .iter()
        .find_map(|(name, system)| property(name).map(|version| format!("{system} {version}")))
        .or_else(|| property("ro.build.display.id").map(|build| format!("build {build}")))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The focused app's package and the screen's state from `dumpsys window`.
fn window_state(dump: &str) -> (Option<String>, Option<String>) {
    let value = |key: &str| {
        dump.split_whitespace()
            .find_map(|token| token.strip_prefix(key))
            .map(str::to_owned)
    };
    let foreground = dump.lines().find_map(|line| {
        let record = line.split("mFocusedApp=ActivityRecord{").nth(1)?;
        let component = record.split_whitespace().find(|token| token.contains('/'))?;
        component.split('/').next().map(str::to_owned)
    });
    let screen = value("mAwake=").map(|awake| {
        let state = if awake == "true" { "on" } else { "off" };
        match value("isKeyguardShowing=").as_deref() {
            Some("true") => format!("{state}, locked"),
            _ => state.to_owned(),
        }
    });
    (foreground, screen)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_dump_gives_the_focused_package_and_the_screen() {
        let dump = "  mCurrentFocus=Window{3b84f2f u0 NotificationShade}\n  \
            mFocusedApp=ActivityRecord{46846017 u0 com.example.app/.MainActivity t609}\n    \
            mAwake=false mScreenOnEarly=false mScreenOnFully=false\n    isKeyguardShowing=true\n";
        assert_eq!(
            window_state(dump),
            (Some("com.example.app".into()), Some("off, locked".into()))
        );
        assert_eq!(window_state("mAwake=true\n"), (None, Some("on".into())));
        assert_eq!(window_state(""), (None, None));
    }

    #[test]
    fn the_system_is_named_by_its_own_property() {
        let lineage = |name: &str| (name == "ro.lineage.version").then(|| "24.0".to_owned());
        assert_eq!(system_build(lineage), "LineageOS 24.0");
        let plain = |name: &str| (name == "ro.build.display.id").then(|| "CP2A".to_owned());
        assert_eq!(system_build(plain), "build CP2A");
    }
}
