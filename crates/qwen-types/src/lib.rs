//! Shared domain types and security primitives for the Qwen Code Rust port.
//!
//! This crate intentionally has no dependency on other workspace crates so that
//! every other crate can depend on it without cycles.

pub mod chat;
pub mod ids;
pub mod paths;
pub mod redact;
pub mod secrets;
pub mod terminal;
pub mod timestamp;

pub use chat::{Message, PermissionMode, Role, ToolCall, ToolDefinition, Usage};
pub use ids::{ModelId, ProviderId, SessionId};
pub use redact::redact_secrets;
pub use terminal::sanitize_terminal_text;
