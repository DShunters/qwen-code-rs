//! Wire protocols shared by the LLM client, SDK, ACP, and session layers.

pub mod sse;
pub mod stream_json;
pub mod transcript;
pub mod wire;

pub use sse::{SseDecoder, SseEvent};
pub use stream_json::StreamJsonEvent;
pub use transcript::TranscriptEntry;
pub use wire::{
    ChatCompletionRequest, EmbeddingData, EmbeddingsInput, EmbeddingsRequest, EmbeddingsResponse,
    EmbeddingsUsage, StreamAccumulator, StreamEvent, WireMessage, parse_stream_event,
};

/// Protocol errors.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    /// JSON serialization/deserialization failure.
    #[error("protocol JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// SSE framing or size-limit violation.
    #[error("SSE protocol error: {0}")]
    Sse(String),
    /// Provider returned an error payload.
    #[error("provider error: {0}")]
    Provider(String),
}
