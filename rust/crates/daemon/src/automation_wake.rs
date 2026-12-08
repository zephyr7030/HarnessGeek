//! The daemon projects automation deadlines onto the supervisor's one wake alarm.

use crate::{process::write_startup_line, recycle::Recycle};
use common::DAEMON_ACTIVE_DUE_PREFIX;
use domain::DomainError;
use runtime::{AutomationWakeDue, AutomationWakeProjection, PortFuture};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI64, Ordering},
};
use tokio::sync::Notify;

pub(crate) struct AlarmDelivery {
    fired: Notify,
    pending: AtomicBool,
    processed: AtomicBool,
    recycle: Arc<Recycle>,
}

impl AlarmDelivery {
    pub(crate) fn new(recycle: Arc<Recycle>) -> Self {
        Self {
            fired: Notify::new(),
            pending: AtomicBool::new(false),
            processed: AtomicBool::new(false),
            recycle,
        }
    }

    pub(crate) fn wake(&self) {
        self.pending.store(true, Ordering::Release);
        self.fired.notify_one();
        self.recycle.changed();
    }

    pub(crate) fn take_processed(&self) -> bool {
        self.processed.swap(false, Ordering::AcqRel)
    }

    /// Releases a supervisor wake that arrived while no scheduler is active to consume it.
    pub(crate) fn acknowledge_unhandled(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
}

pub(crate) struct SupervisorAlarmWake {
    delivery: Arc<AlarmDelivery>,
    acknowledge: AtomicBool,
    last_armed: Arc<AtomicI64>,
}

impl SupervisorAlarmWake {
    pub(crate) fn new(delivery: Arc<AlarmDelivery>, last_armed: Arc<AtomicI64>) -> Self {
        Self {
            delivery,
            acknowledge: AtomicBool::new(false),
            last_armed,
        }
    }

    pub(crate) fn project(&self, due: Option<i64>) -> Result<(), DomainError> {
        if let Some(due) = due {
            write_startup_line(&format!("{DAEMON_ACTIVE_DUE_PREFIX}{due}"))?;
        } else {
            write_startup_line(DAEMON_ACTIVE_DUE_PREFIX)?;
        }
        self.last_armed
            .store(due.unwrap_or_default(), Ordering::Release);
        if self.acknowledge.swap(false, Ordering::AcqRel) {
            self.delivery.processed.store(true, Ordering::Release);
            self.delivery.recycle.changed();
        }
        Ok(())
    }

    /// Waits for the supervisor's alarm; the next projection acknowledges it.
    pub(crate) async fn fired(&self) {
        self.delivery.fired.notified().await;
        self.delivery.pending.store(false, Ordering::Release);
        self.acknowledge.store(true, Ordering::Release);
    }
}

impl AutomationWakeProjection for SupervisorAlarmWake {
    fn arm(&self, due: Option<&AutomationWakeDue>) -> Result<bool, DomainError> {
        self.project(due.map(|due| due.unix_millis.max(1)))?;
        Ok(true)
    }

    fn wait(&self) -> PortFuture<'_, Result<(), DomainError>> {
        Box::pin(async {
            self.fired().await;
            Ok(())
        })
    }
}
