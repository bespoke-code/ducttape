//! MCP adapter: lets an agent drive the open roll.
//!
//! ```text
//! agent ──stdio, MCP── bridge ──Unix socket── endpoint ──> RollApi
//! ```
//!
//! This crate translates between the protocol and
//! [`stitch_application::RollApi`]. It holds no rules about rolls and photos;
//! those are behind the port.

// Tests may use the disk in temporary folders.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod arguments;
mod bridge;
mod endpoint;
mod reply;
mod tools;

pub use bridge::run_bridge;
pub use endpoint::serve;

/// The window and the bridge must be of one version, because they share the
/// tool definitions.
const VERSION: &str = env!("CARGO_PKG_VERSION");
