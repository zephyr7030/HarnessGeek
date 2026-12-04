use crate::{magisk_guard_recovery::ProcFacts, magisk_host::new_uuid};
use contract::UuidV4;
use domain::DomainError;
use persistence::{
    GuardProofDirectory, GuardRecoveryPlan, LifetimeLease, StateStore, build_guard_recovery_plan,
};
use runtime::RuntimeCapabilityPort;
use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// How long a requested recycle waits before the main loop exits, so the settlement that
/// requested it commits and answers first.
const SETTLE_WINDOW: Duration = Duration::from_secs(2);

/// The bound on the orderly shutdown of a recycling daemon; work that outlives it is ended by
/// the exit, and the guards' lifetime pipes turn that into owner-lost cleanup.
const SHUTDOWN_BOUND: Duration = Duration::from_secs(10);

/// How often an instance whose cleanup is unresolved reads the guard proofs again.
const WATCH_POLL: Duration = Duration::from_secs(1);

/// This daemon's decision to replace itself. An execution whose cleanup it cannot prove leaves
/// the instance unable to admit work again, so it exits and the supervisor starts a fresh one,
/// whose startup recovery reads the guard proofs the exit let settle.
#[derive(Default)]
pub(crate) struct Recycle {
    state: Mutex<LoopState>,
    wake: Condvar,
}

#[derive(Default)]
struct LoopState {
    recycle: State,
    changed: bool,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum State {
    #[default]
    Serving,
    Settling,
    Due,
}

impl Recycle {
    pub(crate) fn request(self: &Arc<Self>) {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.recycle != State::Serving {
                return;
            }
            state.recycle = State::Settling;
        }
        let recycle = Arc::clone(self);
        thread::spawn(move || {
            thread::sleep(SETTLE_WINDOW);
            recycle
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .recycle = State::Due;
            recycle.wake.notify_all();
        });
    }

    pub(crate) fn due(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recycle
            == State::Due
    }

    pub(crate) fn changed(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .changed = true;
        self.wake.notify_one();
    }

    /// Coalesces notifications and retains ones delivered before the loop starts waiting.
    pub(crate) fn wait(&self, timeout: Option<Duration>) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let unchanged = |state: &mut LoopState| !state.changed && state.recycle != State::Due;
        let mut state = match timeout {
            Some(timeout) => self.wake.wait_timeout_while(state, timeout, unchanged)
                .unwrap_or_else(PoisonError::into_inner).0,
            None => self.wake.wait_while(state, unchanged).unwrap_or_else(PoisonError::into_inner),
        };
        state.changed = false;
    }

    /// Bounds the orderly shutdown that follows: the process exits once it is done or once
    /// [SHUTDOWN_BOUND] has passed.
    pub(crate) fn bound_shutdown() {
        thread::spawn(|| {
            thread::sleep(SHUTDOWN_BOUND);
            eprintln!("harnessgeekd: recycle shutdown exceeded its bound; exiting");
            std::process::exit(1);
        });
    }
}

/// Resolves this instance's lost readiness from the guard proofs alone (S-EXEC-001). It reads
/// them exactly as a fresh instance's startup recovery would: once that recovery would be clean,
/// this instance is replaced. Until then readiness says whether every unproven guard is still
/// alive to write its verdict, or whether one died without it and only a reboot resolves it.
#[derive(Clone)]
pub(crate) struct CleanupWatch {
    store: Arc<StateStore>,
    lease: Arc<LifetimeLease>,
    canonical_base: PathBuf,
    boot_id: UuidV4,
    capabilities: RuntimeCapabilityPort,
    recycle: Arc<Recycle>,
    watching: Arc<AtomicBool>,
}

impl CleanupWatch {
    pub(crate) fn new(
        store: Arc<StateStore>,
        lease: Arc<LifetimeLease>,
        canonical_base: PathBuf,
        boot_id: UuidV4,
        capabilities: RuntimeCapabilityPort,
        recycle: Arc<Recycle>,
    ) -> Self {
        Self {
            store,
            lease,
            canonical_base,
            boot_id,
            capabilities,
            recycle,
            watching: Arc::default(),
        }
    }

    /// Withdraws readiness under the reason the proofs support now and keeps reading them.
    pub(crate) fn start(&self) -> Result<(), DomainError> {
        self.capabilities
            .withdraw_readiness_as(reason(self.fresh_plan().as_ref()))?;
        if self.watching.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let watch = self.clone();
        thread::spawn(move || {
            loop {
                if !watch.watching.load(Ordering::Acquire) {
                    return;
                }
                let plan = watch.fresh_plan();
                if plan
                    .as_ref()
                    .is_some_and(GuardRecoveryPlan::guards_are_clean)
                {
                    watch.recycle.request();
                    return;
                }
                let _ = watch
                    .capabilities
                    .withdraw_readiness_as(reason(plan.as_ref()));
                thread::sleep(WATCH_POLL);
            }
        });
        Ok(())
    }

    /// Ends the watch thread at its next poll, releasing its hold on the lease.
    pub(crate) fn stop(&self) {
        self.watching.store(false, Ordering::Release);
    }

    /// Whether the readiness of this instance now follows the guard proofs.
    pub(crate) fn active(&self) -> bool {
        self.watching.load(Ordering::Acquire)
    }

    /// The startup recovery plan of an instance that does not exist yet, so every proof is read
    /// as one a replacement would inherit.
    fn fresh_plan(&self) -> Option<GuardRecoveryPlan> {
        let state = self.store.load(&self.lease).ok()?;
        build_guard_recovery_plan(
            &state,
            &new_uuid().ok()?,
            &self.boot_id,
            &GuardProofDirectory::new(&self.canonical_base),
            &ProcFacts,
        )
        .ok()
    }
}

/// Stops a cleanup watch when dropped unless disarmed, so an instance whose start failed leaves no
/// thread holding its lease.
pub(crate) struct StopWatchOnFailure(Option<CleanupWatch>);

impl StopWatchOnFailure {
    pub(crate) fn new(watch: CleanupWatch) -> Self {
        Self(Some(watch))
    }

    pub(crate) fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for StopWatchOnFailure {
    fn drop(&mut self) {
        if let Some(watch) = &self.0 {
            watch.stop();
        }
    }
}

fn reason(plan: Option<&GuardRecoveryPlan>) -> &'static str {
    if plan.is_some_and(GuardRecoveryPlan::may_settle) {
        "EXECUTOR_RECOVERING"
    } else {
        "CLEANUP_UNVERIFIED"
    }
}

#[cfg(test)]
mod tests {
    use super::Recycle;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    #[test]
    fn an_event_delivered_before_wait_is_retained() {
        let recycle = Arc::new(Recycle::default());
        recycle.changed();
        let (finished, done) = std::sync::mpsc::sync_channel(1);
        let waiter = Arc::clone(&recycle);
        let thread = std::thread::spawn(move || {
            waiter.wait(None);
            finished.send(()).unwrap();
        });
        let received = done.recv_timeout(Duration::from_secs(1));
        if received.is_err() {
            recycle.changed();
        }
        thread.join().unwrap();
        received.unwrap();
    }

    #[test]
    fn a_request_becomes_due_after_the_settle_window_and_wakes_a_sleeping_loop() {
        let recycle = Arc::new(Recycle::default());
        recycle.request();
        recycle.request();
        assert!(!recycle.due());
        let started = Instant::now();
        recycle.wait(Some(Duration::from_secs(30)));
        assert!(recycle.due());
        assert!(started.elapsed() >= Duration::from_secs(2));
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
