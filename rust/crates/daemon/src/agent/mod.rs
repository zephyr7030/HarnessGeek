//! The agent subsystem (architecture.md §4): model clients, the turn loop, context assembly,
//! session storage, diffs, agent and skill loading. It runs inside the daemon, which wires
//! Runtime tools and the App link to it.

pub mod catalog;
#[cfg(any(unix, test))]
mod catalog_edit;
pub mod compact;
pub mod context;
pub mod diff;
#[cfg(any(unix, test))]
mod files;
#[cfg(any(unix, test))]
mod state;
#[cfg(any(unix, test))]
pub(crate) use state::{Agent, AgentEvents, DeviceFacts, TurnDeviceFacts};
#[cfg(any(unix, test))]
pub(crate) mod backend;
#[cfg(any(unix, test))]
mod images;
pub mod prompt;
pub mod provider;
pub mod message;
pub mod records;
pub mod runner;
#[cfg(any(unix, test))]
mod sessions;
pub mod settings;
pub mod store;
pub mod tool_inputs;
pub mod tools;
#[cfg(any(unix, test))]
mod turns;

#[cfg(test)]
#[path = "tests/sessions.rs"]
mod session_tests;
