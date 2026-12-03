//! The agent subsystem (architecture.md §4): model clients, the turn loop, context assembly,
//! session storage, diffs, agent and skill loading. It runs inside the daemon, which wires
//! Runtime tools and the App link to it.

pub mod catalog;
mod catalog_edit;
pub mod compact;
pub mod context;
pub mod diff;
pub mod host;
pub mod prompt;
pub mod provider;
pub mod runner;
pub mod settings;
pub mod store;
pub mod tools;
