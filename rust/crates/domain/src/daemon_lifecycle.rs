/// A normal idle exit hands the next alarm to the supervisor without entering its crash backoff.
pub const DAEMON_IDLE_EXIT: u8 = 42;
/// The root-only socket the supervisor uses to forward an App wake to a live daemon.
pub const ACTIVE_DAEMON_WAKE_SOCKET: &str = "daemon-wake.sock";
pub const DAEMON_READY_LINE: &str = "ready";
pub const DAEMON_NEXT_DUE_PREFIX: &str = "next_due_ms=";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DaemonStart {
    Boot,
    Wake,
    Alarm,
    Restart,
}

impl DaemonStart {
    pub const fn argument(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Wake => "wake",
            Self::Alarm => "alarm",
            Self::Restart => "restart",
        }
    }

    pub fn from_argument(reason: &str) -> Option<Self> {
        [Self::Boot, Self::Wake, Self::Alarm, Self::Restart]
            .into_iter()
            .find(|start| start.argument() == reason)
    }
}
