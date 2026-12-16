use crate::agent::message::SessionNotification;
use crate::error::ToolError;
use crate::host::notifications::{SESSION_NOTIFICATION, SessionNotificationResult};
use crate::{
    host::link::server::FrontendRequest,
    host::reverse::{ReverseFrontend, run_frontend_command},
};
use common::ModuleIdentity;
use std::{
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

const QUEUE_CAPACITY: usize = 64;
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(20);
const NOTIFICATION_PERMISSION: &str = "android.permission.POST_NOTIFICATIONS";

pub(crate) struct NoticeQueue {
    frontend: Arc<ReverseFrontend>,
    queue: mpsc::SyncSender<QueuedNotice>,
}

struct QueuedNotice {
    notice: SessionNotification,
    _activity: FrontendRequest,
}

impl NoticeQueue {
    pub(crate) fn start(
        frontend: Arc<ReverseFrontend>,
        identity: ModuleIdentity,
        permits: impl Fn(&SessionNotification) -> Result<bool, ToolError> + Send + 'static,
    ) -> Self {
        let (queue, notices) = mpsc::sync_channel::<QueuedNotice>(QUEUE_CAPACITY);
        let worker = Arc::clone(&frontend);
        thread::spawn(move || {
            if let Err(error) = grant_frontend_permission(identity) {
                eprintln!("harnessgeekd: cannot grant frontend notification permission: {}", error.reason);
            }
            for task in notices {
                if let Err(error) = deliver(&worker, &task.notice, &permits) {
                    eprintln!(
                        "harnessgeekd: notification delivery failed: {:?} {} {:?}",
                        error.code, error.reason, error.peer_reason
                    );
                }
            }
        });
        Self { frontend, queue }
    }

    pub(crate) fn enqueue(&self, notice: SessionNotification) {
        if self.frontend.visible() {
            return;
        }
        if let Some(activity) = self.frontend.reserve_activity()
            && self.queue.try_send(QueuedNotice { notice, _activity: activity }).is_err()
        {
            eprintln!("harnessgeekd: notification queue cannot accept another request");
        }
    }
}

fn deliver(
    frontend: &ReverseFrontend,
    notice: &SessionNotification,
    permits: &impl Fn(&SessionNotification) -> Result<bool, ToolError>,
) -> Result<(), ToolError> {
    frontend.request::<SessionNotificationResult>(SESSION_NOTIFICATION, notice, DELIVERY_TIMEOUT, || {
        if frontend.visible() {
            return Ok(false);
        }
        permits(notice)
    })?;
    Ok(())
}

pub(crate) fn grant_frontend_permission(identity: ModuleIdentity) -> Result<(), ToolError> {
    let args = grant_permission_args(identity);
    run_frontend_command("/system/bin/pm", &args)?;
    let overlay_args = grant_overlay_args(identity);
    if let Err(error) = run_frontend_command("/system/bin/appops", &overlay_args) {
        eprintln!("harnessgeekd: cannot grant frontend overlay appop: {}", error.reason);
    }
    Ok(())
}

fn grant_permission_args(identity: ModuleIdentity) -> [&'static str; 5] {
    ["grant", "--user", "0", identity.frontend_package, NOTIFICATION_PERMISSION]
}

fn grant_overlay_args(identity: ModuleIdentity) -> [&'static str; 6] {
    ["set", "--user", "0", identity.frontend_package, "SYSTEM_ALERT_WINDOW", "allow"]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::message::SessionNotificationKind;
    use crate::host::link::server::Pusher;
    use crate::id::UuidV4;

    #[test]
    fn a_disabled_notification_does_not_attempt_to_wake_the_app() {
        let notice = SessionNotification {
            session_id: UuidV4::parse("00000000-0000-4000-8000-000000000001").unwrap(),
            kind: SessionNotificationKind::Question,
        };
        let frontend = ReverseFrontend::new(ModuleIdentity::debug(), Arc::new(Pusher::default()));
        assert!(deliver(&frontend, &notice, &|_| Ok(false)).is_ok());
    }

    #[test]
    fn notification_permission_grant_targets_the_module_frontend_package() {
        assert_eq!(
            grant_permission_args(ModuleIdentity::debug()),
            ["grant", "--user", "0", "com.harnessgeek.debug", "android.permission.POST_NOTIFICATIONS",]
        );
        assert_eq!(
            grant_permission_args(ModuleIdentity::stable()),
            ["grant", "--user", "0", "com.harnessgeek", "android.permission.POST_NOTIFICATIONS",]
        );
        assert_eq!(
            grant_overlay_args(ModuleIdentity::debug()),
            ["set", "--user", "0", "com.harnessgeek.debug", "SYSTEM_ALERT_WINDOW", "allow"]
        );
        assert_eq!(
            grant_overlay_args(ModuleIdentity::stable()),
            ["set", "--user", "0", "com.harnessgeek", "SYSTEM_ALERT_WINDOW", "allow"]
        );
    }
}
