//! Foreground screen-operation overlay coordination (ui.md §2.4, architecture.md §6).
//!
//! Pushes `screen_overlay` global events while a turn operates another app's screen, wakes a cold
//! App via `ReverseFrontend` if needed (background automations), and synchronizes 2-frame hide/show
//! around `visual.observe` screenshots so captured PNGs never include the overlay.

use crate::host::link::server::Pusher;
use crate::host::reverse::ReverseFrontend;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const UPDATE_OPERATION: &str = "screen_overlay.update";
const CAPTURE_HIDE_OPERATION: &str = "screen_overlay.capture_hide";
const WAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CAPTURE_HIDE_TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) struct ScreenOverlay {
    pusher: Arc<Pusher>,
    frontend: Arc<ReverseFrontend>,
    state: Mutex<Option<Value>>,
    seq: AtomicU64,
    waking: AtomicBool,
}

impl ScreenOverlay {
    pub(crate) fn new(pusher: Arc<Pusher>, frontend: Arc<ReverseFrontend>) -> Self {
        Self { pusher, frontend, state: Mutex::new(None), seq: AtomicU64::new(0), waking: AtomicBool::new(false) }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// Publishes the latest overlay state to the App, waking a cold frontend when an automation
    /// starts operating the screen while no UI is connected.
    pub(crate) fn update(self: &Arc<Self>, payload: Value) {
        let active = payload["active"] == Value::Bool(true);
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            *state = active.then(|| payload.clone());
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.pusher.push(None, seq, "screen_overlay", payload);
        if active && !self.pusher.connected() && !self.waking.swap(true, Ordering::AcqRel) {
            let overlay = Arc::clone(self);
            let _ = thread::Builder::new().name("daemon-overlay-wake".to_owned()).spawn(move || {
                if let Some(_activity) = overlay.frontend.reserve_activity() {
                    let latest = overlay.state.lock().unwrap_or_else(PoisonError::into_inner).clone();
                    if let Some(latest) = latest {
                        let _ = overlay
                            .frontend
                            .request::<Value>(UPDATE_OPERATION, latest, WAKE_TIMEOUT, || Ok(overlay.is_active()));
                    }
                }
                overlay.waking.store(false, Ordering::Release);
            });
        }
    }

    /// Re-sends the active overlay state after a fresh frontend link handshakes.
    pub(crate) fn sync_current(&self) {
        let current = self.state.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(payload) = current {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            self.pusher.push(None, seq, "screen_overlay", payload);
        }
    }

    /// Synchronously hides or restores the overlay around `screencap` when connected and active.
    pub(crate) fn set_capture_hidden(&self, hidden: bool) {
        if !self.pusher.connected() {
            return;
        }
        if hidden && !self.is_active() {
            return;
        }
        let _ = self.pusher.reverse_request(
            CAPTURE_HIDE_OPERATION,
            json!({"hidden": hidden}),
            Instant::now() + CAPTURE_HIDE_TIMEOUT,
        );
    }
}
