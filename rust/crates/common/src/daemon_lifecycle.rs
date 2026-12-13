/// A normal idle exit hands the next alarm to the supervisor without entering its crash backoff.
pub const DAEMON_IDLE_EXIT: u8 = 42;
/// The root-only socket the supervisor uses to forward an App wake to a live daemon.
pub const ACTIVE_DAEMON_WAKE_SOCKET: &str = "daemon-wake.sock";
pub const DAEMON_READY_LINE: &str = "ready";
pub const DAEMON_NEXT_DUE_PREFIX: &str = "next_due_ms=";
pub const DAEMON_WATCH_NETWORK_LINE: &str = "watch=network";
pub const DAEMON_ACTIVE_DUE_PREFIX: &str = "active_due_ms=";
pub const DAEMON_MAINTENANCE_DUE_PREFIX: &str = "maintenance_due_ms=";
pub const SUPERVISOR_ALARM_ENV: &str = "HARNESSGEEK_SUPERVISOR_ALARM";
pub const DAEMON_APP_WAKE: u8 = 1;
pub const DAEMON_ALARM_WAKE: u8 = 2;
/// Linux rtnetlink groups for link, IPv4 route/rule and IPv6 route/rule notifications.
/// Android can switch the default by changing policy rules while both route tables stay intact.
pub const ROUTE_NOTIFICATION_GROUPS: [u32; 5] = [1, 7, 8, 11, 19];

pub fn route_notification_mask() -> u32 {
    ROUTE_NOTIFICATION_GROUPS.into_iter().map(|group| 1 << (group - 1)).fold(0, |mask, group| mask | group)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DaemonStart {
    Boot,
    Wake,
    Alarm,
    Network,
    Restart,
}

impl DaemonStart {
    pub const fn argument(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Wake => "wake",
            Self::Alarm => "alarm",
            Self::Network => "network",
            Self::Restart => "restart",
        }
    }

    pub fn from_argument(reason: &str) -> Option<Self> {
        [Self::Boot, Self::Wake, Self::Alarm, Self::Network, Self::Restart]
            .into_iter()
            .find(|start| start.argument() == reason)
    }
}

/// The file in the data root's `logs/` where the supervisor keeps the daemon's stderr.
pub const LOG_FILE_NAME: &str = "daemon-stderr.log";
/// The rotated files kept behind the current one; the oldest is discarded once the chain is full.
pub const LOG_BACKUP_FILES: usize = 2;

/// The `index`th rotated file behind the log at `path`; `1` is the newest.
pub fn log_backup_path(path: &std::path::Path, index: usize) -> std::path::PathBuf {
    let mut shifted = path.as_os_str().to_owned();
    shifted.push(format!(".{index}"));
    std::path::PathBuf::from(shifted)
}
