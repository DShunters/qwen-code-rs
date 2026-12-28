//! Stream-JSON / NDJSON events emitted by the headless SDK adapter.

use qwen_types::{Message, Usage};
use serde::{Deserialize, Serialize};

/// One NDJSON event written by `--output-format stream-json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamJsonEvent {
    /// Initial handshake event.
    System {
        /// Event subtype (`init`).
        subtype: String,
        /// Session id.
        session_id: String,
        /// Model name.
        model: String,
        /// Working directory.
        cwd: String,
        /// Exposed tool names.
        tools: Vec<String>,
    },
    /// Assistant text delta.
    AssistantDelta {
        /// Session id.
        session_id: String,
        /// Incremental text.
        delta: String,
    },
    /// Complete assistant message.
    Assistant {
        /// Session id.
        session_id: String,
        /// Assistant message.
        message: Message,
    },
    /// Tool call request.
    ToolUse {
        /// Session id.
        session_id: String,
        /// Tool call id.
        id: String,
        /// Tool name.
        name: String,
        /// Raw JSON arguments.
        input: serde_json::Value,
    },
    /// Tool result.
    ToolResult {
        /// Session id.
        session_id: String,
        /// Tool call id.
        tool_call_id: String,
        /// Tool name.
        name: String,
        /// Result text.
        content: String,
        /// Whether execution failed.
        is_error: bool,
    },
    /// Final result event.
    Result {
        /// Event subtype (`success` or `error`).
        subtype: String,
        /// Session id.
        session_id: String,
        /// Final text result.
        result: String,
        /// Whether the turn failed.
        is_error: bool,
        /// Number of model turns.
        num_turns: u32,
        /// Token usage.
        usage: Usage,
    },
}

impl StreamJsonEvent {
    /// Serializes the event as one NDJSON line terminated by `\n`.
    pub fn to_ndjson_line(&self) -> Result<String, serde_json::Error> {
        let mut line = serde_json::to_string(self)?;
        line.push('\n');
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_tagged_events() {
        let event = StreamJsonEvent::AssistantDelta {
            session_id: "s1".to_string(),
            delta: "hi".to_string(),
        };
        let line = event.to_ndjson_line().unwrap();
        assert!(line.ends_with('\n'));
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["type"], "assistant_delta");
        assert_eq!(value["delta"], "hi");
    }
}
