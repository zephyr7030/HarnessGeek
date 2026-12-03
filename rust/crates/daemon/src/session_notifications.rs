use crate::frontend::{FrontendRequest, Pusher};
use contract::{ErrorCode, SESSION_NOTIFICATION, SessionNotification, SessionNotificationResult};
use domain::{DomainError, ModuleIdentity};
use std::{
    process::{Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const QUEUE_CAPACITY: usize = 64;
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(15);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_RECHECK: Duration = Duration::from_millis(50);
const SERVICE: &str = "com.harnessgeek.app.ReverseRequestService";
const NOTIFICATION_PERMISSION: &str = "android.permission.POST_NOTIFICATIONS";

pub(crate) struct NoticeQueue {
    pusher: Arc<Pusher>,
    queue: mpsc::SyncSender<QueuedNotice>,
}

struct QueuedNotice {
    notice: SessionNotification,
    _activity: FrontendRequest,
}

impl NoticeQueue {
    pub(crate) fn start(
        identity: ModuleIdentity,
        pusher: Arc<Pusher>,
        permits: impl Fn(&SessionNotification) -> Result<bool, DomainError> + Send + 'static,
    ) -> Self {
        let (queue, notices) = mpsc::sync_channel::<QueuedNotice>(QUEUE_CAPACITY);
        let frontend = Arc::clone(&pusher);
        thread::spawn(move || {
            let component = format!("{}/{SERVICE}", identity.frontend_package);
            for task in notices {
                if let Err(error) = deliver(&frontend, &component, &task.notice, &permits) {
                    eprintln!(
                        "harnessgeekd: notification delivery failed: {:?} {} {:?}",
                        error.code, error.reason, error.peer_reason
                    );
                }
            }
        });
        Self { pusher, queue }
    }

    pub(crate) fn enqueue(&self, notice: SessionNotification) {
        if self.pusher.frontend_visible() {
            return;
        }
        if let Some(activity) = self.pusher.reserve_activity()
            && self
                .queue
                .try_send(QueuedNotice {
                    notice,
                    _activity: activity,
                })
                .is_err()
        {
            eprintln!("harnessgeekd: notification queue cannot accept another request");
        }
    }
}

fn deliver(
    frontend: &Pusher,
    component: &str,
    notice: &SessionNotification,
    permits: &impl Fn(&SessionNotification) -> Result<bool, DomainError>,
) -> Result<(), DomainError> {
    if frontend.frontend_visible() || !permits(notice)? {
        return Ok(());
    }
    if frontend.connected() {
        match send_notice(frontend, notice, Instant::now() + DELIVERY_TIMEOUT) {
            Err(error) if error.code == ErrorCode::IoError && !frontend.connected() => {}
            result => return result,
        }
    }
    let result = (|| {
        service_command("start-foreground-service", component)?;
        let deadline = Instant::now() + DELIVERY_TIMEOUT;
        frontend.wait_for_connection(deadline)?;
        if frontend.frontend_visible() || !permits(notice)? {
            return Ok(());
        }
        send_notice(frontend, notice, deadline)
    })();
    if let Err(error) = service_command("stopservice", component) {
        eprintln!(
            "harnessgeekd: cannot stop short frontend service: {}",
            error.reason
        );
    }
    result
}

fn send_notice(
    frontend: &Pusher,
    notice: &SessionNotification,
    deadline: Instant,
) -> Result<(), DomainError> {
    let payload = serde_json::to_value(notice).map_err(|_| {
        DomainError::new(
            ErrorCode::InternalError,
            "cannot encode session notification",
        )
    })?;
    let reply = frontend.reverse_request(SESSION_NOTIFICATION, payload, deadline)?;
    if let Some(error) = reply.get("error") {
        let code =
            serde_json::from_value(error["code"].clone()).unwrap_or(ErrorCode::InternalError);
        let mut refusal = DomainError::new(code, "frontend refused notification");
        refusal.peer_reason = error["reason"].as_str().map(str::to_owned);
        return Err(refusal);
    }
    serde_json::from_value::<SessionNotificationResult>(reply).map_err(|_| {
        DomainError::new(
            ErrorCode::ProtocolIncompatible,
            "invalid frontend notification reply",
        )
    })?;
    Ok(())
}

fn service_command(action: &str, component: &str) -> Result<(), DomainError> {
    run_command(
        "/system/bin/am",
        &[
            action,
            "--user",
            "0",
            "--include-stopped-packages",
            "-n",
            component,
        ],
    )
}

pub(crate) fn grant_frontend_permission(identity: ModuleIdentity) -> Result<(), DomainError> {
    run_command(
        "/system/bin/pm",
        &[
            "grant",
            "--user",
            "0",
            identity.frontend_package,
            NOTIFICATION_PERMISSION,
        ],
    )
}

fn run_command(program: &str, args: &[&str]) -> Result<(), DomainError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| {
            DomainError::os(
                ErrorCode::IoError,
                "cannot start Android frontend command",
                &error,
            )
        })?;
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let mut error =
                    DomainError::new(ErrorCode::IoError, "Android frontend command failed");
                error.peer_reason = Some(status.to_string());
                return Err(error);
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(COMMAND_RECHECK),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(error) => DomainError::os(
                        ErrorCode::IoError,
                        "cannot wait for Android frontend command",
                        &error,
                    ),
                    Ok(_) => {
                        DomainError::new(ErrorCode::Timeout, "Android frontend command timed out")
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::{SessionNotificationKind, UuidV4};

    #[test]
    fn a_disabled_notification_does_not_attempt_to_wake_the_app() {
        let notice = SessionNotification {
            session_id: UuidV4::parse("00000000-0000-4000-8000-000000000001").unwrap(),
            kind: SessionNotificationKind::Question,
        };
        assert!(deliver(&Pusher::default(), "unused", &notice, &|_| Ok(false)).is_ok());
    }
}
