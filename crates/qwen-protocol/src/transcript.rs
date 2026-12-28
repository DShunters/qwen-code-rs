//! Transcript entries persisted in session logs (JSONL friendly).

use qwen_types::{ToolCall, Usage};
use serde::{Deserialize, Serialize};

/// One entry in a conversation transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptEntry {
    /// Session metadata marker.
    Meta {
        /// Session identifier.
        session_id: String,
        /// Working directory.
        cwd: String,
        /// Model name.
        model: String,
        /// Creation timestamp (RFC 3339).
        created_at: String,
    },
    /// User message.
    User {
        /// Message text.
        content: String,
        /// Timestamp (RFC 3339).
        timestamp: String,
    },
    /// Assistant message.
    Assistant {
        /// Text content.
        content: Option<String>,
        /// Requested tool calls.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
        /// Timestamp (RFC 3339).
        timestamp: String,
    },
    /// Tool result.
    ToolResult {
        /// Tool call id.
        tool_call_id: String,
        /// Tool name.
        name: String,
        /// Result content.
        content: String,
        /// Whether execution failed.
        is_error: bool,
        /// Timestamp (RFC 3339).
        timestamp: String,
    },
    /// Token usage marker.
    Usage {
        /// Usage values.
        usage: Usage,
        /// Timestamp (RFC 3339).
        timestamp: String,
    },
}
