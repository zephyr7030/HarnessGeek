use std::{
    sync::{Arc, Condvar, Mutex, PoisonError},
    thread,
    time::Duration,
};

/// How long a requested recycle waits before the main loop exits, so the settlement that
/// requested it commits and answers first.
const SETTLE_WINDOW: Duration = Duration::from_secs(2);

/// The bound on the orderly shutdown of a recycling daemon; work that outlives it is ended by
/// the exit, and the guards' lifetime pipes turn that into owner-lost cleanup.
const SHUTDOWN_BOUND: Duration = Duration::from_secs(10);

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
