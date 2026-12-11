#![forbid(unsafe_code)]

mod agent_tools;
mod artifacts;
mod automation;
mod common;
mod envelope;
mod internal;
mod link;
mod results;
mod tools;
mod transcript;
// Both product crates use this module while they still share the contract's input types.
#[path = "../../daemon/src/tools/schema.rs"]
pub mod tool_schema;
#[path = "../../daemon/src/tools/error.rs"]
mod error;

pub use agent_tools::*;
pub use artifacts::*;
pub use automation::*;
pub use common::*;
pub use envelope::*;
pub use error::ToolError;
pub use internal::*;
pub use link::*;
pub use results::*;
pub use tools::*;
pub use transcript::*;

pub const PROTOCOL_VERSION: u32 = 1;
pub const STORE_SCHEMA_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: u64 = 262_144;
pub const SETTLEMENT_RESERVE_FLOOR: u64 = 16_384;
