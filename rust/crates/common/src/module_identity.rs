use std::path::{Path, PathBuf};

/// Fixed identities shared by the supervisor and daemon (architecture.md §1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleIdentity {
    pub module_id: &'static str,
    pub frontend_package: &'static str,
    pub socket_name: &'static str,
}

impl ModuleIdentity {
    pub const fn stable() -> Self {
        Self {
            module_id: "harnessgeek",
            frontend_package: "com.harnessgeek",
            socket_name: "harnessgeek.com.harnessgeek.u0.v1",
        }
    }

    pub const fn debug() -> Self {
        Self {
            module_id: "harnessgeek_debug",
            frontend_package: "com.harnessgeek.debug",
            socket_name: "harnessgeek.com.harnessgeek.debug.u0.v1",
        }
    }

    pub fn for_module_id(id: &str) -> Option<Self> {
        [Self::stable(), Self::debug()]
            .into_iter()
            .find(|identity| identity.module_id == id)
    }

    /// The daemon's root-only state, outside the module directory that updates replace.
    pub fn state_base(&self) -> PathBuf {
        Path::new("/data/adb/harnessgeek").join(self.module_id)
    }

    /// The owner of this device-encrypted directory authenticates the user-0 frontend.
    pub fn frontend_data(&self) -> PathBuf {
        Path::new("/data/user_de/0").join(self.frontend_package)
    }

    pub fn wake_lock_name(&self) -> String {
        format!("harnessgeek_{}", self.module_id)
    }
}
