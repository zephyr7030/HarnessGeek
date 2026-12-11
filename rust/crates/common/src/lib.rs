//! What the daemon and the supervisor share: the module identity and the lifecycle protocol.
#![forbid(unsafe_code)]

mod daemon_lifecycle;
mod files;
mod module_identity;

pub use daemon_lifecycle::*;
pub use files::*;
pub use module_identity::*;
