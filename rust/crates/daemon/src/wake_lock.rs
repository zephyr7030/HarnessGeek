use domain::ModuleIdentity;
use std::{
    fs::OpenOptions,
    io::{self, Write},
};

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) struct WakeLock {
    name: String,
    held: bool,
    last_error: Option<(bool, String)>,
}

#[cfg_attr(not(unix), allow(dead_code))]
impl WakeLock {
    pub(crate) fn new(identity: ModuleIdentity) -> Self {
        Self {
            name: identity.wake_lock_name(),
            held: false,
            last_error: None,
        }
    }

    pub(crate) fn set(&mut self, required: bool) {
        if let Some(message) = self.set_with(required, |path, name| {
            OpenOptions::new().write(true).open(path)?.write_all(name)
        }) {
            eprintln!("harnessgeekd: {message}");
        }
    }

    pub(crate) fn set_with(
        &mut self,
        required: bool,
        mut write: impl FnMut(&str, &[u8]) -> io::Result<()>,
    ) -> Option<String> {
        if self.held == required {
            self.last_error = None;
            return None;
        }
        let path = if required {
            "/sys/power/wake_lock"
        } else {
            "/sys/power/wake_unlock"
        };
        match write(path, self.name.as_bytes()) {
            Ok(()) => {
                self.held = required;
                self.last_error = None;
                None
            }
            Err(error) => {
                let message = format!(
                    "cannot {} daemon wake lock ({path}): {error}",
                    if required { "acquire" } else { "release" }
                );
                if self.last_error.as_ref() == Some(&(required, message.clone())) {
                    None
                } else {
                    self.last_error = Some((required, message.clone()));
                    Some(message)
                }
            }
        }
    }
}

impl Drop for WakeLock {
    fn drop(&mut self) {
        self.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::WakeLock;
    use domain::ModuleIdentity;
    use std::io;

    #[test]
    fn v3_wake_lock_failure_logs_once_per_state_transition_and_continues() {
        let mut lock = WakeLock::new(ModuleIdentity::stable());
        let deny = |_path: &str, _name: &[u8]| Err(io::Error::from(io::ErrorKind::PermissionDenied));

        let first = lock.set_with(true, deny);
        assert!(first.is_some());
        assert!(!lock.held);

        // Same required state + same error does not spam stderr.
        assert_eq!(lock.set_with(true, deny), None);

        // Transitioning back to idle clears error state so a new failure logs once.
        assert_eq!(lock.set_with(false, deny), None);
        assert!(lock.set_with(true, deny).is_some());

        // Succeeding recovers normally.
        assert_eq!(lock.set_with(true, |_, _| Ok(())), None);
        assert!(lock.held);
    }
}
