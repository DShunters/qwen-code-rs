//! OpenAI-compatible chat-completions wire types and streaming accumulator.

use std::collections::BTreeMap;

use qwen_types::{Message, Role, ToolCall, ToolDefinition, Usage};
use serde::{Deserialize, Serialize};

use crate::ProtocolError;

/// Tool declaration in OpenAI wire format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireTool {
    /// Always `function`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Function definition.
    pub function: WireFunction,
}

/// Function definition in OpenAI wire format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireFunction {
    /// Function name.
    pub name: String,
    /// Function description.
    #[serde(default)]
    pub description: String,
    /// JSON Schema parameters.
    pub parameters: serde_json::Value,
}

/// Tool call in a request or response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireToolCall {
    /// Call id.
    pub id: String,
    /// Always `function`.
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    /// Function name and JSON arguments.
    pub function: WireToolCallFunction,
}

fn function_type() -> String {
    "function".to_string()
}

/// Function payload of a tool call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireToolCallFunction {
    /// Function name.
    pub name: String,
    /// Raw JSON arguments.
    #[serde(default)]
    pub arguments: String,
}

/// Message in OpenAI wire format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireMessage {
    /// Role string (`system`, `user`, `assistant`, `tool`).
    pub role: String,
    /// Text content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Tool calls on an assistant message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<WireToolCall>,
    /// Tool call id on a tool message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Optional tool name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl From<&Message> for WireMessage {
    fn from(message: &Message) -> Self {
        match message.role {
            Role::System => Self {
                role: "system".to_string(),
                content: message.content.clone(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: None,
            },
            Role::User => Self {
                role: "user".to_string(),
                content: message.content.clone(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: None,
            },
            Role::Assistant => Self {
                role: "assistant".to_string(),
                content: message.content.clone(),
                tool_calls: message
                    .tool_calls
                    .iter()
                    .map(|call| WireToolCall {
                        id: call.id.clone(),
                        kind: function_type(),
                        function: WireToolCallFunction {
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        },
                    })
                    .collect(),
                tool_call_id: None,
                name: None,
            },
            Role::Tool => Self {
                role: "tool".to_string(),
                content: message.content.clone(),
                tool_calls: Vec::new(),
                tool_call_id: message.tool_call_id.clone(),
                name: message.name.clone(),
            },
        }
    }
}

/// OpenAI-compatible chat-completions request.
#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionRequest {
    /// Model name.
    pub model: String,
    /// Conversation messages.
    pub messages: Vec<WireMessage>,
    /// Tool declarations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<WireTool>>,
    /// Whether to stream SSE.
    pub stream: bool,
    /// Ask providers to emit usage in the final stream chunk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<StreamOptions>,
    /// Max output tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Sampling temperature.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
}

/// Stream options accepted by OpenAI-compatible providers.
#[derive(Debug, Clone, Serialize)]
pub struct StreamOptions {
    /// Include final usage chunk.
    pub include_usage: bool,
}

impl ChatCompletionRequest {
    /// Builds a streaming request from domain messages and tool definitions.
    pub fn new(
        model: impl Into<String>,
        messages: &[Message],
        tools: &[ToolDefinition],
        max_tokens: Option<u32>,
    ) -> Self {
        let wire_tools = if tools.is_empty() {
            None
        } else {
            Some(
                tools
                    .iter()
                    .map(|tool| WireTool {
                        kind: function_type(),
                        function: WireFunction {
                            name: tool.name.clone(),
                            description: tool.description.clone(),
                            parameters: tool.parameters.clone(),
                        },
                    })
                    .collect(),
            )
        };
        Self {
            model: model.into(),
            messages: messages.iter().map(WireMessage::from).collect(),
            tools: wire_tools,
            stream: true,
            stream_options: Some(StreamOptions {
                include_usage: true,
            }),
            max_tokens,
            temperature: None,
        }
    }
}

/// Normalized streaming event produced from provider chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// Incremental text delta.
    Delta(String),
    /// Incremental tool-call delta.
    ToolCallDelta {
        /// Tool call index in the assistant message.
        index: usize,
        /// Provider call id (usually on first delta).
        id: Option<String>,
        /// Tool name (usually on first delta).
        name: Option<String>,
        /// JSON argument fragment.
        arguments: String,
    },
    /// Token usage update.
    Usage(Usage),
    /// Stream finished with optional finish reason.
    Done {
        /// Provider finish reason if present.
        finish_reason: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
struct ChunkEnvelope {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
    #[serde(default)]
    usage: Option<ChunkUsage>,
    #[serde(default)]
    error: Option<ChunkError>,
}

#[derive(Debug, Deserialize)]
struct ChunkChoice {
    #[serde(default)]
    delta: ChunkDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ChunkToolCall>,
}

#[derive(Debug, Deserialize)]
struct ChunkToolCall {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<ChunkFunction>,
}

#[derive(Debug, Deserialize)]
struct ChunkFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(clippy::struct_field_names)]
struct ChunkUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct ChunkError {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<serde_json::Value>,
}

/// Parses one SSE `data:` payload into zero or more normalized events.
pub fn parse_stream_event(data: &str) -> Result<Vec<StreamEvent>, ProtocolError> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(Vec::new());
    }
    let envelope: ChunkEnvelope = serde_json::from_str(trimmed)?;
    if let Some(error) = envelope.error {
        let code = error
            .code
            .map_or_else(|| "unknown".to_string(), |v| v.to_string());
        let message = error
            .message
            .unwrap_or_else(|| "provider returned an error".to_string());
        return Err(ProtocolError::Provider(format!("{message} (code {code})")));
    }
    let mut events = Vec::new();
    for choice in envelope.choices {
        if let Some(content) = choice.delta.content
            && !content.is_empty()
        {
            events.push(StreamEvent::Delta(content));
        }
        for call in choice.delta.tool_calls {
            let (name, arguments) = match call.function {
                Some(function) => (
                    function.name.filter(|n| !n.is_empty()),
                    function.arguments.unwrap_or_default(),
                ),
                None => (None, String::new()),
            };
            events.push(StreamEvent::ToolCallDelta {
                index: call.index,
                id: call.id.filter(|v| !v.is_empty()),
                name,
                arguments,
            });
        }
        if let Some(reason) = choice.finish_reason {
            events.push(StreamEvent::Done {
                finish_reason: Some(reason),
            });
        }
    }
    if let Some(usage) = envelope.usage {
        events.push(StreamEvent::Usage(Usage {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
        }));
    }
    Ok(events)
}

#[derive(Debug, Default)]
struct PendingToolCall {
    id: Option<String>,
    name: String,
    arguments: String,
}

/// Accumulates stream events into a complete assistant message.
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    content: String,
    tool_calls: BTreeMap<usize, PendingToolCall>,
    usage: Usage,
    finish_reason: Option<String>,
}

impl StreamAccumulator {
    /// Applies one stream event.
    pub fn apply(&mut self, event: &StreamEvent) {
        match event {
            StreamEvent::Delta(text) => self.content.push_str(text),
            StreamEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments,
            } => {
                let pending = self.tool_calls.entry(*index).or_default();
                if let Some(id) = id
                    && !id.is_empty()
                {
                    pending.id = Some(id.clone());
                }
                if let Some(name) = name
                    && !name.is_empty()
                {
                    pending.name.clone_from(name);
                }
                pending.arguments.push_str(arguments);
            }
            StreamEvent::Usage(usage) => self.usage.add(*usage),
            StreamEvent::Done { finish_reason } => {
                if finish_reason.is_some() {
                    self.finish_reason.clone_from(finish_reason);
                }
            }
        }
    }

    /// Returns the finish reason if the provider sent one.
    pub fn finish_reason(&self) -> Option<&str> {
        self.finish_reason.as_deref()
    }

    /// Finalizes the accumulated content and tool calls.
    pub fn into_parts(self) -> (Option<String>, Vec<ToolCall>, Usage) {
        let content = if self.content.is_empty() {
            None
        } else {
            Some(self.content)
        };
        let tool_calls = self
            .tool_calls
            .into_iter()
            .map(|(index, pending)| ToolCall {
                id: pending.id.unwrap_or_else(|| format!("call_{index}")),
                name: pending.name,
                arguments: pending.arguments,
            })
            .collect();
        (content, tool_calls, self.usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_messages_and_tools() {
        let mut assistant = Message::assistant("hi");
        assistant.tool_calls.push(ToolCall {
            id: "c1".to_string(),
            name: "read_file".to_string(),
            arguments: "{\"path\":\"a\"}".to_string(),
        });
        let request = ChatCompletionRequest::new(
            "qwen-plus",
            &[Message::user("hello"), assistant],
            &[ToolDefinition {
                name: "read_file".to_string(),
                description: "read".to_string(),
                parameters: serde_json::json!({"type":"object"}),
            }],
            Some(1024),
        );
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value["messages"][1]["tool_calls"][0]["function"]["name"],
            "read_file"
        );
        assert_eq!(value["tools"][0]["type"], "function");
        assert!(value["stream"].as_bool().unwrap());
    }

    #[test]
    fn accumulates_streaming_tool_calls() {
        let mut accumulator = StreamAccumulator::default();
        for data in [
            r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"{"choices":[{"delta":{"content":"lo","tool_calls":[{"index":0,"id":"c1","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}"#,
        ] {
            for event in parse_stream_event(data).unwrap() {
                accumulator.apply(&event);
            }
        }
        assert_eq!(accumulator.finish_reason(), Some("tool_calls"));
        let (content, calls, usage) = accumulator.into_parts();
        assert_eq!(content.as_deref(), Some("Hello"));
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "c1");
        assert_eq!(calls[0].arguments, "{\"path\":\"a\"}");
        assert_eq!(usage.total_tokens, 14);
    }

    #[test]
    fn surfaces_provider_error() {
        let error =
            parse_stream_event(r#"{"error":{"message":"bad key","code":401}}"#).unwrap_err();
        assert!(error.to_string().contains("bad key"));
    }
}

/// Embeddings input: either a single string or a batch of strings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EmbeddingsInput {
    /// One input string.
    Single(String),
    /// Multiple input strings.
    Batch(Vec<String>),
}

/// OpenAI-compatible embeddings request.
#[derive(Debug, Clone, Serialize)]
pub struct EmbeddingsRequest {
    /// Embeddings model name.
    pub model: String,
    /// Input text(s) to embed.
    pub input: EmbeddingsInput,
    /// Optional output dimensions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<u32>,
}

/// One embedding vector returned by the provider.
#[derive(Debug, Clone, Deserialize)]
pub struct EmbeddingData {
    /// Embedding vector.
    pub embedding: Vec<f32>,
    /// Position of this input in the request batch.
    #[serde(default)]
    pub index: usize,
}

/// Token usage reported for an embeddings request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmbeddingsUsage {
    /// Prompt tokens consumed.
    #[serde(default)]
    pub prompt_tokens: u64,
    /// Total tokens consumed.
    #[serde(default)]
    pub total_tokens: u64,
}

/// OpenAI-compatible embeddings response.
#[derive(Debug, Clone, Deserialize)]
pub struct EmbeddingsResponse {
    /// Returned embedding vectors.
    pub data: Vec<EmbeddingData>,
    /// Model reported by the provider.
    #[serde(default)]
    pub model: Option<String>,
    /// Usage reported by the provider.
    #[serde(default)]
    pub usage: Option<EmbeddingsUsage>,
}
