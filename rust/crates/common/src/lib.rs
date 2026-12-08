//! What the daemon and the supervisor share: the module identity and the lifecycle protocol.
#![forbid(unsafe_code)]

mod daemon_lifecycle;
mod module_identity;

pub use daemon_lifecycle::*;
pub use module_identity::*;
