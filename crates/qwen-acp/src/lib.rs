//! Agent Client Protocol (ACP) adapter over JSON-RPC 2.0 line framing.
//!
//! Supported methods: `initialize`, `session/new`, `session/prompt`,
//! `session/cancel`, `session/load` (in-memory). Unknown methods return a
//! JSON-RPC method-not-found error.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use qwen_engine::{Engine, EngineEvent};
use qwen_session::Session;
use qwen_types::terminal::sanitize_terminal_text;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum JSON-RPC line size (4 MiB).
pub const MAX_ACP_LINE_BYTES: usize = 4 * 1024 * 1024;

/// ACP errors.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    /// Transport I/O failure.
    #[error("ACP transport I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization failure.
    #[error("ACP JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Line exceeded size limit.
    #[error("ACP message exceeds size limit")]
    TooLarge,
}

/// ACP JSON-RPC server.
pub struct AcpServer {
    engine: Arc<Engine>,
    sessions: BTreeMap<String, Session>,
    cwd: PathBuf,
    model: String,
}

impl AcpServer {
    /// Creates an ACP server backed by a shared engine.
    pub const fn new(engine: Arc<Engine>, cwd: PathBuf, model: String) -> Self {
        Self {
            engine,
            sessions: BTreeMap::new(),
            cwd,
            model,
        }
    }

    /// Serves newline-delimited JSON-RPC until EOF.
    pub async fn serve<R, W>(&mut self, reader: R, mut writer: W) -> Result<(), AcpError>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut reader = reader;
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line).await?;
            if read == 0 {
                break;
            }
            if line.len() > MAX_ACP_LINE_BYTES {
                return Err(AcpError::TooLarge);
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let request: Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(error) => {
                    let response =
                        error_response(Value::Null, -32700, &format!("parse error: {error}"));
                    write_json_line(&mut writer, &response).await?;
                    continue;
                }
            };
            let id = request.get("id").cloned();
            let notifications = self.handle_request(&request).await;
            for notification in notifications {
                write_json_line(&mut writer, &notification).await?;
            }
            if let Some(id) = id {
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let response = self.dispatch_response(method, id, &request);
                write_json_line(&mut writer, &response).await?;
            }
        }
        Ok(())
    }

    /// Processes a parsed JSON-RPC request and returns all notifications to emit.
    pub async fn handle_request(&mut self, request: &Value) -> Vec<Value> {
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            return Vec::new();
        };
        if method != "session/prompt" {
            return Vec::new();
        }
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        let prompt = extract_prompt_text(&params);
        let session = self
            .sessions
            .entry(session_id.clone())
            .or_insert_with(|| Session::new(self.cwd.clone(), self.model.clone(), None));
        let mut events = Vec::new();
        let result = self
            .engine
            .run_turn(session, &prompt, &mut |event| match event {
                EngineEvent::Delta(delta) => events.push(notification(
                    "session/update",
                    json!({
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": sanitize_terminal_text(&delta)}
                        }
                    }),
                )),
                EngineEvent::ToolCall {
                    id,
                    name,
                    arguments,
                } => events.push(notification(
                    "session/update",
                    json!({
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call",
                            "toolCallId": id,
                            "title": name,
                            "rawInput": arguments
                        }
                    }),
                )),
                EngineEvent::ToolResult {
                    id,
                    name: _,
                    content,
                    is_error,
                } => events.push(notification(
                    "session/update",
                    json!({
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": id,
                            "status": if is_error { "failed" } else { "completed" },
                            "content": [{"type": "content", "content": {"type": "text", "text": sanitize_terminal_text(&content)}}]
                        }
                    }),
                )),
                EngineEvent::Warning(warning) => events.push(notification(
                    "session/update",
                    json!({
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": format!("warning: {warning}")}
                        }
                    }),
                )),
            })
            .await;
        if let Err(error) = result {
            events.push(notification(
                "session/update",
                json!({
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": format!("error: {}", sanitize_terminal_text(&error.to_string()))}
                    }
                }),
            ));
        }
        events
    }

    fn dispatch_response(&mut self, method: &str, id: Value, request: &Value) -> Value {
        match method {
            "initialize" => success_response(
                id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": false,
                        "promptCapabilities": {"image": false, "audio": false, "embeddedContext": true}
                    },
                    "agentInfo": {"name": "qwen-code-rs", "version": env!("CARGO_PKG_VERSION")}
                }),
            ),
            "session/new" => {
                let session = Session::new(self.cwd.clone(), self.model.clone(), None);
                let session_id = session.id.as_str().to_string();
                self.sessions.insert(session_id.clone(), session);
                success_response(id, json!({"sessionId": session_id}))
            }
            "session/load" => {
                let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if self.sessions.contains_key(&session_id) {
                    success_response(id, json!({"sessionId": session_id}))
                } else {
                    error_response(id, -32004, "session not found")
                }
            }
            "session/prompt" => {
                let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
                let prompt = extract_prompt_text(&params);
                if prompt.trim().is_empty() {
                    return error_response(id, -32602, "prompt must contain text content");
                }
                success_response(id, json!({"stopReason": "end_turn"}))
            }
            "session/cancel" => success_response(id, json!({})),
            other => error_response(id, -32601, &format!("method not found: {other}")),
        }
    }
}

fn extract_prompt_text(params: &Value) -> String {
    let Some(blocks) = params.get("prompt").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("text")
            && let Some(text) = block.get("text").and_then(Value::as_str)
        {
            parts.push(text.to_string());
        }
    }
    parts.join("\n")
}

fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

fn success_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

async fn write_json_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &Value,
) -> Result<(), AcpError> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_text_blocks_only() {
        let params = json!({
            "prompt": [
                {"type": "text", "text": "hello"},
                {"type": "image", "data": "ignored"},
                {"type": "text", "text": "world"}
            ]
        });
        assert_eq!(extract_prompt_text(&params), "hello\nworld");
    }
}
