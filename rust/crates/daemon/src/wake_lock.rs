use domain::ModuleIdentity;
use std::{
    fs::OpenOptions,
    io::{self, Write},
};

pub(crate) struct WakeLock {
    name: String,
    held: bool,
}

impl WakeLock {
    pub(crate) fn new(identity: ModuleIdentity) -> Self {
        Self {
            name: identity.wake_lock_name(),
            held: false,
        }
    }

    pub(crate) fn set(&mut self, required: bool) -> io::Result<()> {
        if self.held == required {
            return Ok(());
        }
        let path = if required {
            "/sys/power/wake_lock"
        } else {
            "/sys/power/wake_unlock"
        };
        OpenOptions::new()
            .write(true)
            .open(path)?
            .write_all(self.name.as_bytes())?;
        self.held = required;
        Ok(())
    }
}

impl Drop for WakeLock {
    fn drop(&mut self) {
        if let Err(error) = self.set(false) {
            eprintln!("harnessgeekd: cannot release wake lock: {error}");
        }
    }
}
