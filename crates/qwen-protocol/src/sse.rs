//! Bounded, incremental Server-Sent Events decoder.

use crate::ProtocolError;

/// Default maximum bytes per SSE line.
pub const DEFAULT_MAX_LINE_BYTES: usize = 1_048_576;
/// Default maximum bytes for one SSE event data payload.
pub const DEFAULT_MAX_EVENT_BYTES: usize = 8 * 1_048_576;

/// A decoded SSE event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// Optional event name (`event:` field). Defaults to `message`.
    pub event: String,
    /// Concatenated `data:` lines.
    pub data: String,
}

/// Incremental byte-oriented SSE decoder with bounded buffering.
#[derive(Debug)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    event_name: Option<String>,
    data_lines: Vec<String>,
    data_bytes: usize,
    max_line_bytes: usize,
    max_event_bytes: usize,
}

impl Default for SseDecoder {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_EVENT_BYTES)
    }
}

impl SseDecoder {
    /// Creates a decoder with explicit line and event size limits.
    pub const fn new(max_line_bytes: usize, max_event_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            event_name: None,
            data_lines: Vec::new(),
            data_bytes: 0,
            max_line_bytes,
            max_event_bytes,
        }
    }

    /// Feeds raw bytes and returns any complete events.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, ProtocolError> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(position) = self.buffer.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=position).collect();
            // Drop the newline and optional preceding CR.
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.len() > self.max_line_bytes {
                return Err(ProtocolError::Sse(
                    "SSE line exceeds size limit".to_string(),
                ));
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            if let Some(event) = self.process_line(&text)? {
                events.push(event);
            }
        }
        if self.buffer.len() > self.max_line_bytes {
            return Err(ProtocolError::Sse(
                "unterminated SSE line exceeds size limit".to_string(),
            ));
        }
        Ok(events)
    }

    fn process_line(&mut self, line: &str) -> Result<Option<SseEvent>, ProtocolError> {
        if line.is_empty() {
            return Ok(self.flush_event());
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').map_or((line, ""), |(field, value)| {
            (field, value.strip_prefix(' ').unwrap_or(value))
        });
        match field {
            "event" => {
                if value.len() > 256 {
                    return Err(ProtocolError::Sse("SSE event name too long".to_string()));
                }
                self.event_name = Some(value.to_string());
            }
            "data" => {
                self.data_bytes = self.data_bytes.saturating_add(value.len() + 1);
                if self.data_bytes > self.max_event_bytes {
                    return Err(ProtocolError::Sse(
                        "SSE event data exceeds size limit".to_string(),
                    ));
                }
                self.data_lines.push(value.to_string());
            }
            "id" | "retry" => {}
            _ => {}
        }
        Ok(None)
    }

    fn flush_event(&mut self) -> Option<SseEvent> {
        let event_name = self
            .event_name
            .take()
            .unwrap_or_else(|| "message".to_string());
        if self.data_lines.is_empty() {
            self.data_bytes = 0;
            return None;
        }
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        self.data_bytes = 0;
        Some(SseEvent {
            event: event_name,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_events_across_chunks() {
        let mut decoder = SseDecoder::default();
        assert_eq!(decoder.push(b"data: {\"a\":1}\n").unwrap().len(), 0);
        let events = decoder.push(b"\n").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "{\"a\":1}");
    }

    #[test]
    fn handles_crlf_multiline_and_comments() {
        let mut decoder = SseDecoder::default();
        let events = decoder
            .push(b": keepalive\r\nevent: delta\r\ndata: line1\r\ndata: line2\r\n\r\n")
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, "delta");
        assert_eq!(events[0].data, "line1\nline2");
    }

    #[test]
    fn rejects_oversized_event() {
        let mut decoder = SseDecoder::new(1024, 10);
        let result = decoder.push(b"data: 12345678901\n\n");
        assert!(result.is_err());
    }

    proptest::proptest! {
        #[test]
        fn never_panics_on_arbitrary_bytes(bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..4096)) {
            let mut decoder = SseDecoder::default();
            let _ = decoder.push(&bytes);
        }
    }
}
