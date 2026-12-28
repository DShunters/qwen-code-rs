//! Headless execution and NDJSON stream-json SDK adapters.
//!
//! Stdout is reserved as the wire channel: callers pass a writer explicitly and
//! diagnostics must never be written there.

use std::io;
use std::path::Path;
use std::sync::Mutex;

use qwen_engine::{Engine, EngineError, EngineEvent, TurnOutcome};
use qwen_protocol::StreamJsonEvent;
use qwen_session::Session;
use qwen_types::terminal::sanitize_terminal_text;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

/// Headless output mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputFormat {
    /// Final answer text only.
    Text,
    /// One JSON result object.
    Json,
    /// Newline-delimited JSON events.
    StreamJson,
}

impl std::str::FromStr for OutputFormat {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            "stream-json" | "stream_json" | "streamjson" => Ok(Self::StreamJson),
            other => Err(format!(
                "invalid output format '{other}' (expected text, json, or stream-json)"
            )),
        }
    }
}

/// SDK errors.
#[derive(Debug, thiserror::Error)]
pub enum SdkError {
    /// Engine failure.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// Stdout/writer failure.
    #[error("output write failed: {0}")]
    Io(#[from] io::Error),
    /// JSON serialization failure.
    #[error("JSON serialization failed: {0}")]
    Json(#[from] serde_json::Error),
}

/// Final headless result summary.
#[derive(Debug, Clone)]
pub struct HeadlessResult {
    /// Engine outcome.
    pub outcome: TurnOutcome,
    /// Whether the prompt failed.
    pub is_error: bool,
}

#[derive(Serialize)]
struct JsonResult<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    subtype: &'static str,
    session_id: &'a str,
    result: &'a str,
    is_error: bool,
    num_turns: u32,
    usage: qwen_types::Usage,
}

/// Runs one prompt headlessly, writing according to `format`.
pub async fn run_headless<W: AsyncWriteExt + Unpin>(
    engine: &Engine,
    session: &mut Session,
    prompt: &str,
    format: OutputFormat,
    writer: &mut W,
) -> Result<HeadlessResult, SdkError> {
    match format {
        OutputFormat::StreamJson => run_headless_streaming(engine, session, prompt, writer).await,
        OutputFormat::Text | OutputFormat::Json => {
            let outcome = engine.run_turn(session, prompt, &mut |_event| {}).await?;
            let session_id = session.id.as_str();
            let safe_content = sanitize_terminal_text(&outcome.content);
            if format == OutputFormat::Text {
                writer.write_all(safe_content.as_bytes()).await?;
                if !safe_content.ends_with('\n') {
                    writer.write_all(b"\n").await?;
                }
            } else {
                let result = JsonResult {
                    kind: "result",
                    subtype: "success",
                    session_id,
                    result: &safe_content,
                    is_error: false,
                    num_turns: outcome.num_turns,
                    usage: outcome.usage,
                };
                let line = serde_json::to_string(&result)?;
                writer.write_all(line.as_bytes()).await?;
                writer.write_all(b"\n").await?;
            }
            writer.flush().await?;
            Ok(HeadlessResult {
                outcome,
                is_error: false,
            })
        }
    }
}

/// Runs one prompt emitting live stream-json events (deltas, tools, results).
pub async fn run_headless_streaming<W: AsyncWriteExt + Unpin>(
    engine: &Engine,
    session: &mut Session,
    prompt: &str,
    writer: &mut W,
) -> Result<HeadlessResult, SdkError> {
    let session_id = session.id.as_str().to_string();
    write_event(
        writer,
        &StreamJsonEvent::System {
            subtype: "init".to_string(),
            session_id: session_id.clone(),
            model: session.model.clone(),
            cwd: session.cwd.display().to_string(),
            tools: Vec::new(),
        },
    )
    .await?;

    let events: Mutex<Vec<StreamJsonEvent>> = Mutex::new(Vec::new());
    let outcome = engine
        .run_turn(session, prompt, &mut |event| {
            if let Ok(mut queue) = events.lock() {
                match event {
                    EngineEvent::Delta(delta) => queue.push(StreamJsonEvent::AssistantDelta {
                        session_id: session_id.clone(),
                        delta: sanitize_terminal_text(&delta),
                    }),
                    EngineEvent::ToolCall {
                        id,
                        name,
                        arguments,
                    } => {
                        let input = serde_json::from_str(&arguments)
                            .unwrap_or_else(|_| serde_json::json!({"raw": arguments}));
                        queue.push(StreamJsonEvent::ToolUse {
                            session_id: session_id.clone(),
                            id,
                            name,
                            input,
                        });
                    }
                    EngineEvent::ToolResult {
                        id,
                        name,
                        content,
                        is_error,
                    } => queue.push(StreamJsonEvent::ToolResult {
                        session_id: session_id.clone(),
                        tool_call_id: id,
                        name,
                        content: sanitize_terminal_text(&content),
                        is_error,
                    }),
                    EngineEvent::Warning(_) => {}
                }
            }
        })
        .await?;

    let queued = events
        .into_inner()
        .map_err(|_| SdkError::Io(io::Error::other("event queue poisoned")))?;
    for event in queued {
        write_event(writer, &event).await?;
    }
    write_event(
        writer,
        &StreamJsonEvent::Assistant {
            session_id: session_id.clone(),
            message: qwen_types::Message::assistant(sanitize_terminal_text(&outcome.content)),
        },
    )
    .await?;
    write_event(
        writer,
        &StreamJsonEvent::Result {
            subtype: "success".to_string(),
            session_id,
            result: sanitize_terminal_text(&outcome.content),
            is_error: false,
            num_turns: outcome.num_turns,
            usage: outcome.usage,
        },
    )
    .await?;
    writer.flush().await?;
    Ok(HeadlessResult {
        outcome,
        is_error: false,
    })
}

async fn write_event<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    event: &StreamJsonEvent,
) -> Result<(), SdkError> {
    let line = event.to_ndjson_line()?;
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

/// Default context file path helper used by SDK consumers.
pub fn default_context_file(workspace: &Path) -> std::path::PathBuf {
    workspace.join("QWEN.md")
}
