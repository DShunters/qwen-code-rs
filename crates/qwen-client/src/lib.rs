//! OpenAI-compatible chat client with streaming, timeouts, rustls, and SSRF
//! protections for user-configured endpoints.

use std::net::IpAddr;
use std::time::Duration;

use futures_util::StreamExt;
use qwen_protocol::wire::{
    ChatCompletionRequest, EmbeddingsRequest, EmbeddingsResponse, StreamEvent,
};
use qwen_protocol::{ProtocolError, SseDecoder, StreamAccumulator, parse_stream_event};
use qwen_types::secrets::{ExposeSecret, SecretString};
use qwen_types::{ToolCall, Usage};
use reqwest::Url;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use thiserror::Error;

/// Default maximum bytes accepted from a streaming response.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Client configuration.
#[derive(Clone)]
pub struct ClientConfig {
    /// Base URL (for example `https://example.com/v1`).
    pub base_url: String,
    /// Optional separate base URL for embeddings (defaults to `base_url`).
    pub embeddings_base_url: Option<String>,
    /// API key, if any.
    pub api_key: Option<SecretString>,
    /// Optional separate API key for embeddings (defaults to `api_key`).
    pub embeddings_api_key: Option<SecretString>,
    /// Timeout waiting for response headers/first byte.
    pub first_payload_timeout: Duration,
    /// Idle timeout between stream chunks.
    pub stream_idle_timeout: Duration,
    /// Whether private/loopback endpoint addresses are explicitly allowed.
    pub allow_private_endpoints: bool,
    /// Whether plain HTTP on loopback is explicitly allowed.
    pub allow_insecure_localhost: bool,
    /// Maximum bytes accepted from the response stream.
    pub max_response_bytes: usize,
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("base_url", &self.base_url)
            .field("embeddings_base_url", &self.embeddings_base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field(
                "embeddings_api_key",
                &self.embeddings_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("first_payload_timeout", &self.first_payload_timeout)
            .field("stream_idle_timeout", &self.stream_idle_timeout)
            .field("allow_private_endpoints", &self.allow_private_endpoints)
            .field("allow_insecure_localhost", &self.allow_insecure_localhost)
            .field("max_response_bytes", &self.max_response_bytes)
            .finish()
    }
}

impl ClientConfig {
    /// Creates a config with conservative defaults.
    pub fn new(base_url: impl Into<String>, api_key: Option<SecretString>) -> Self {
        Self {
            base_url: base_url.into(),
            embeddings_base_url: None,
            api_key,
            embeddings_api_key: None,
            first_payload_timeout: Duration::from_secs(60),
            stream_idle_timeout: Duration::from_secs(120),
            allow_private_endpoints: false,
            allow_insecure_localhost: false,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

/// Client errors.
#[derive(Debug, Error)]
pub enum ClientError {
    /// Invalid client configuration.
    #[error("client configuration error: {0}")]
    Config(String),
    /// Endpoint URL rejected by SSRF/scheme policy.
    #[error("endpoint rejected: {0}")]
    BlockedEndpoint(String),
    /// HTTP transport error.
    #[error("HTTP request failed: {0}")]
    Transport(String),
    /// Provider returned a non-success HTTP status.
    #[error("provider HTTP {status}: {message}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Redacted/truncated response message.
        message: String,
    },
    /// Protocol/parsing error.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// Timed out waiting for data.
    #[error("provider stream timed out: {0}")]
    Timeout(String),
    /// Response exceeded configured size limit.
    #[error("provider response exceeded {0} byte limit")]
    TooLarge(usize),
}

/// Completed assistant turn.
#[derive(Debug, Clone)]
pub struct Completion {
    /// Final assistant text.
    pub content: Option<String>,
    /// Accumulated tool calls.
    pub tool_calls: Vec<ToolCall>,
    /// Token usage.
    pub usage: Usage,
    /// Provider finish reason.
    pub finish_reason: Option<String>,
}

/// LLM HTTP client.
#[derive(Debug, Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    config: ClientConfig,
    chat_url: Url,
    embeddings_url: Url,
}

impl LlmClient {
    /// Builds a client and validates the endpoint syntax synchronously.
    pub fn new(config: ClientConfig) -> Result<Self, ClientError> {
        if config.max_response_bytes == 0 {
            return Err(ClientError::Config(
                "max_response_bytes must be positive".to_string(),
            ));
        }
        let url = chat_completions_url(&config.base_url)?;
        validate_endpoint_syntax(
            &url,
            config.allow_private_endpoints,
            config.allow_insecure_localhost,
        )?;
        let embeddings_base = config
            .embeddings_base_url
            .as_deref()
            .unwrap_or(&config.base_url);
        let embeddings_url = embeddings_url(embeddings_base)?;
        validate_endpoint_syntax(
            &embeddings_url,
            config.allow_private_endpoints,
            config.allow_insecure_localhost,
        )?;
        let http = reqwest::Client::builder()
            .use_rustls_tls()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .user_agent(format!("qwen-code-rs/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| ClientError::Transport(error.to_string()))?;
        Ok(Self {
            http,
            config,
            chat_url: url,
            embeddings_url,
        })
    }

    /// Client configuration.
    pub const fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// Streams a chat completion, invoking `on_event` for every delta.
    ///
    /// Retries are attempted only before any response bytes/events are
    /// received, so consumers never see duplicated partial output.
    pub async fn stream_chat<F>(
        &self,
        request: &ChatCompletionRequest,
        mut on_event: F,
    ) -> Result<Completion, ClientError>
    where
        F: FnMut(StreamEvent),
    {
        validate_endpoint_syntax(
            &self.chat_url,
            self.config.allow_private_endpoints,
            self.config.allow_insecure_localhost,
        )?;
        validate_resolved_hosts(
            &self.chat_url,
            self.config.allow_private_endpoints,
            self.config.allow_insecure_localhost,
        )
        .await?;

        let body =
            serde_json::to_vec(request).map_err(|error| ClientError::Config(error.to_string()))?;
        let max_attempts = 3_u32;
        let mut attempt = 0_u32;
        loop {
            attempt += 1;
            let mut builder = self
                .http
                .post(self.chat_url.clone())
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "text/event-stream")
                .body(body.clone());
            if let Some(key) = &self.config.api_key {
                builder = builder.header(AUTHORIZATION, format!("Bearer {}", key.expose_secret()));
            }
            let response = match builder.send().await {
                Ok(response) => response,
                Err(error) if attempt < max_attempts => {
                    tracing::warn!(
                        attempt,
                        "provider request failed; retrying: {}",
                        qwen_types::redact_secrets(&error.to_string())
                    );
                    tokio::time::sleep(Duration::from_millis(200 * u64::from(attempt))).await;
                    continue;
                }
                Err(error) => {
                    return Err(ClientError::Transport(qwen_types::redact_secrets(
                        &error.to_string(),
                    )));
                }
            };
            let status = response.status();
            if !status.is_success() {
                let mut limited = response;
                let mut bytes = Vec::new();
                while let Ok(Some(chunk)) = limited.chunk().await {
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() > 64 * 1024 {
                        break;
                    }
                }
                let message = qwen_types::sanitize_terminal_text(&String::from_utf8_lossy(&bytes));
                let message = truncate(&qwen_types::redact_secrets(&message), 2000);
                if attempt < max_attempts
                    && (status.as_u16() == 408
                        || status.as_u16() == 429
                        || status.is_server_error())
                {
                    tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
                    continue;
                }
                return Err(ClientError::Http {
                    status: status.as_u16(),
                    message,
                });
            }

            let mut accumulator = StreamAccumulator::default();
            let mut decoder = SseDecoder::default();
            let mut stream = response.bytes_stream();
            let mut total_bytes = 0usize;
            let mut first_chunk = true;
            loop {
                let next = if first_chunk {
                    tokio::time::timeout(self.config.first_payload_timeout, stream.next()).await
                } else {
                    tokio::time::timeout(self.config.stream_idle_timeout, stream.next()).await
                };
                let chunk = match next {
                    Ok(Some(Ok(bytes))) => bytes,
                    Ok(Some(Err(error))) => {
                        return Err(ClientError::Transport(qwen_types::redact_secrets(
                            &error.to_string(),
                        )));
                    }
                    Ok(None) => break,
                    Err(_) => {
                        return Err(ClientError::Timeout(if first_chunk {
                            "timeout waiting for first payload".to_string()
                        } else {
                            "timeout waiting for next stream chunk".to_string()
                        }));
                    }
                };
                first_chunk = false;
                total_bytes = total_bytes.saturating_add(chunk.len());
                if total_bytes > self.config.max_response_bytes {
                    return Err(ClientError::TooLarge(self.config.max_response_bytes));
                }
                let events = decoder.push(&chunk)?;
                for event in events {
                    if event.data.trim() == "[DONE]" {
                        let done = StreamEvent::Done {
                            finish_reason: None,
                        };
                        accumulator.apply(&done);
                        on_event(done);
                        continue;
                    }
                    let parsed = parse_stream_event(&event.data)?;
                    for stream_event in parsed {
                        accumulator.apply(&stream_event);
                        on_event(stream_event);
                    }
                }
            }
            let finish_reason = accumulator.finish_reason().map(str::to_owned);
            let (content, tool_calls, usage) = accumulator.into_parts();
            return Ok(Completion {
                content,
                tool_calls,
                usage,
                finish_reason,
            });
        }
    }

    /// Runs a non-streaming-style completion by collecting stream events.
    pub async fn complete(
        &self,
        request: &ChatCompletionRequest,
    ) -> Result<Completion, ClientError> {
        self.stream_chat(request, |_event| {}).await
    }

    /// Embeddings endpoint URL used by this client.
    pub const fn embeddings_url(&self) -> &Url {
        &self.embeddings_url
    }

    /// Requests embeddings from the configured embeddings endpoint.
    ///
    /// The embeddings endpoint may be configured separately from the chat
    /// endpoint via `embeddingsBaseUrl`/`QWEN_EMBEDDINGS_BASE_URL`.
    pub async fn embed(
        &self,
        request: &EmbeddingsRequest,
    ) -> Result<EmbeddingsResponse, ClientError> {
        validate_endpoint_syntax(
            &self.embeddings_url,
            self.config.allow_private_endpoints,
            self.config.allow_insecure_localhost,
        )?;
        validate_resolved_hosts(
            &self.embeddings_url,
            self.config.allow_private_endpoints,
            self.config.allow_insecure_localhost,
        )
        .await?;
        let body =
            serde_json::to_vec(request).map_err(|error| ClientError::Config(error.to_string()))?;
        let api_key = self
            .config
            .embeddings_api_key
            .as_ref()
            .or(self.config.api_key.as_ref());
        let max_attempts = 3_u32;
        let mut attempt = 0_u32;
        loop {
            attempt += 1;
            let mut builder = self
                .http
                .post(self.embeddings_url.clone())
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "application/json")
                .body(body.clone());
            if let Some(key) = api_key {
                builder = builder.header(AUTHORIZATION, format!("Bearer {}", key.expose_secret()));
            }
            let response = match builder.send().await {
                Ok(response) => response,
                Err(error) if attempt < max_attempts => {
                    tracing::warn!(
                        attempt,
                        "embeddings request failed; retrying: {}",
                        qwen_types::redact_secrets(&error.to_string())
                    );
                    tokio::time::sleep(Duration::from_millis(200 * u64::from(attempt))).await;
                    continue;
                }
                Err(error) => {
                    return Err(ClientError::Transport(qwen_types::redact_secrets(
                        &error.to_string(),
                    )));
                }
            };
            let status = response.status();
            let bytes = read_bounded_body(
                response,
                self.config.max_response_bytes,
                self.config.first_payload_timeout,
            )
            .await?;
            if !status.is_success() {
                let message = qwen_types::sanitize_terminal_text(&String::from_utf8_lossy(&bytes));
                let message = truncate(&qwen_types::redact_secrets(&message), 2000);
                if attempt < max_attempts
                    && (status.as_u16() == 408
                        || status.as_u16() == 429
                        || status.is_server_error())
                {
                    tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
                    continue;
                }
                return Err(ClientError::Http {
                    status: status.as_u16(),
                    message,
                });
            }
            return serde_json::from_slice(&bytes)
                .map_err(|error| ClientError::Protocol(ProtocolError::from(error)));
        }
    }
}

async fn read_bounded_body(
    response: reqwest::Response,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, ClientError> {
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    loop {
        let next = tokio::time::timeout(timeout, stream.next())
            .await
            .map_err(|_| ClientError::Timeout("timeout waiting for response body".to_string()))?;
        match next {
            Some(Ok(chunk)) => {
                if bytes.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(ClientError::TooLarge(max_bytes));
                }
                bytes.extend_from_slice(&chunk);
            }
            Some(Err(error)) => {
                return Err(ClientError::Transport(qwen_types::redact_secrets(
                    &error.to_string(),
                )));
            }
            None => break,
        }
    }
    Ok(bytes)
}

fn embeddings_url(base_url: &str) -> Result<Url, ClientError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ClientError::Config("empty embeddings base URL".to_string()));
    }
    let url_text = if trimmed.ends_with("/embeddings") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/embeddings")
    };
    Url::parse(&url_text).map_err(|error| ClientError::Config(format!("invalid URL: {error}")))
}

fn chat_completions_url(base_url: &str) -> Result<Url, ClientError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ClientError::Config("empty base URL".to_string()));
    }
    let url_text = if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    };
    Url::parse(&url_text).map_err(|error| ClientError::Config(format!("invalid URL: {error}")))
}

/// Validates URL scheme, credentials, and literal host/IP policy.
pub fn validate_endpoint_syntax(
    url: &Url,
    allow_private_endpoints: bool,
    allow_insecure_localhost: bool,
) -> Result<(), ClientError> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ClientError::BlockedEndpoint(
            "URL must not contain embedded credentials".to_string(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| ClientError::BlockedEndpoint("URL has no host".to_string()))?;
    let lower = host.to_ascii_lowercase();
    if is_metadata_host(&lower) {
        return Err(ClientError::BlockedEndpoint(
            "metadata/link-local endpoints are forbidden".to_string(),
        ));
    }
    let loopback = is_loopback_host(&lower);
    match url.scheme() {
        "https" => {}
        "http" if loopback && allow_insecure_localhost => {}
        other => {
            return Err(ClientError::BlockedEndpoint(format!(
                "scheme '{other}' is not allowed (HTTPS required; plain HTTP only for explicitly allowed loopback)"
            )));
        }
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_loopback_ip(ip) {
            if !allow_private_endpoints && !allow_insecure_localhost {
                return Err(ClientError::BlockedEndpoint(
                    "loopback endpoint not allowed without explicit opt-in".to_string(),
                ));
            }
            if is_link_local(ip) || is_unspecified_or_multicast(ip) {
                return Err(ClientError::BlockedEndpoint(format!(
                    "IP address {ip} is link-local, unspecified, or multicast"
                )));
            }
        } else {
            check_ip_policy(ip, allow_private_endpoints)?;
        }
    } else if loopback && !allow_private_endpoints && !allow_insecure_localhost {
        return Err(ClientError::BlockedEndpoint(
            "loopback endpoint not allowed unless allow_private_endpoints or allow_insecure_localhost is set"
                .to_string(),
        ));
    }
    Ok(())
}

async fn validate_resolved_hosts(
    url: &Url,
    allow_private_endpoints: bool,
    allow_insecure_localhost: bool,
) -> Result<(), ClientError> {
    let host = url
        .host_str()
        .ok_or_else(|| ClientError::BlockedEndpoint("URL has no host".to_string()))?;
    if host.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let lookup = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| ClientError::Timeout("DNS resolution timeout".to_string()))?
    .map_err(|error| ClientError::Transport(format!("DNS resolution failed: {error}")))?;
    let mut resolved_any = false;
    for address in lookup {
        resolved_any = true;
        let ip = address.ip();
        if is_loopback_ip(ip) {
            if !allow_private_endpoints && !allow_insecure_localhost {
                return Err(ClientError::BlockedEndpoint(
                    "hostname resolves to loopback without explicit opt-in".to_string(),
                ));
            }
            if is_link_local(ip) || is_unspecified_or_multicast(ip) {
                return Err(ClientError::BlockedEndpoint(format!(
                    "IP address {ip} is link-local, unspecified, or multicast"
                )));
            }
        } else {
            check_ip_policy(ip, allow_private_endpoints)?;
        }
    }
    if !resolved_any {
        return Err(ClientError::Transport(
            "hostname did not resolve".to_string(),
        ));
    }
    Ok(())
}

fn check_ip_policy(ip: IpAddr, allow_private: bool) -> Result<(), ClientError> {
    if is_link_local(ip) || is_unspecified_or_multicast(ip) {
        return Err(ClientError::BlockedEndpoint(format!(
            "IP address {ip} is link-local, unspecified, or multicast"
        )));
    }
    if !allow_private && is_private_or_loopback(ip) {
        return Err(ClientError::BlockedEndpoint(format!(
            "IP address {ip} is private/loopback and not explicitly allowed"
        )));
    }
    Ok(())
}

fn is_metadata_host(host: &str) -> bool {
    matches!(
        host,
        "169.254.169.254" | "metadata.google.internal" | "metadata" | "fd00:ec2::254"
    )
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

const fn is_loopback_ip(ip: IpAddr) -> bool {
    ip.is_loopback()
}

const fn is_private_or_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            v6.is_loopback() || (segments[0] & 0xfe00) == 0xfc00 || (segments[0] & 0xffc0) == 0xfe80
        }
    }
}

const fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.octets()[0] == 169 && v4.octets()[1] == 254,
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            (segments[0] & 0xffc0) == 0xfe80
        }
    }
}

const fn is_unspecified_or_multicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_unspecified() || v4.is_multicast(),
        IpAddr::V6(v6) => v6.is_unspecified() || v6.is_multicast(),
    }
}

fn truncate(input: &str, max_chars: usize) -> String {
    qwen_types::terminal::truncate_chars(input, max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn endpoint_policy_blocks_ssrf_and_plain_http() {
        let metadata = Url::parse("https://169.254.169.254/latest").unwrap();
        assert!(validate_endpoint_syntax(&metadata, true, true).is_err());

        let plain = Url::parse("http://example.com/v1").unwrap();
        assert!(validate_endpoint_syntax(&plain, true, true).is_err());

        let private = Url::parse("https://10.0.0.5/v1").unwrap();
        assert!(validate_endpoint_syntax(&private, false, false).is_err());
        assert!(validate_endpoint_syntax(&private, true, false).is_ok());

        let creds = Url::parse("https://user:pass@example.com/v1").unwrap();
        assert!(validate_endpoint_syntax(&creds, true, true).is_err());
    }

    #[tokio::test]
    async fn streams_sse_from_mock_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(index) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..index]).to_ascii_lowercase();
                    let content_length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= index + 4 + content_length {
                        break;
                    }
                }
            }
            let request_text = String::from_utf8_lossy(&request).to_string();
            assert!(
                request_text
                    .to_ascii_lowercase()
                    .contains("authorization: bearer test-key")
            );
            let body = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Connection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n",
                "data: [DONE]\n\n"
            );
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });

        let mut config = ClientConfig::new(
            format!("http://127.0.0.1:{}/v1", addr.port()),
            Some(SecretString::from("test-key".to_string())),
        );
        config.allow_private_endpoints = true;
        config.allow_insecure_localhost = true;
        let client = LlmClient::new(config).unwrap();
        let request =
            ChatCompletionRequest::new("test-model", &[qwen_types::Message::user("hi")], &[], None);
        let mut deltas = String::new();
        let completion = client
            .stream_chat(&request, |event| {
                if let StreamEvent::Delta(text) = event {
                    deltas.push_str(&text);
                }
            })
            .await
            .unwrap();
        assert_eq!(deltas, "Hello");
        assert_eq!(completion.content.as_deref(), Some("Hello"));
        assert_eq!(completion.usage.total_tokens, 5);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn embeds_against_separate_embeddings_endpoint() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 2048];
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(index) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..index]).to_ascii_lowercase();
                    let content_length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= index + 4 + content_length {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&request).to_string();
            assert!(text.starts_with("POST /embed/embeddings "));
            assert!(
                text.to_ascii_lowercase()
                    .contains("authorization: bearer embed-key")
            );
            assert!(text.contains("\"input\":\"hello\""));
            let body = "{\"data\":[{\"embedding\":[0.25,0.5],\"index\":0}],\"model\":\"embed-1\"}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });

        let mut config = ClientConfig::new(
            "http://127.0.0.1:1/v1".to_string(),
            Some(SecretString::from("chat-key".to_string())),
        );
        config.embeddings_base_url = Some(format!("http://127.0.0.1:{}/embed", addr.port()));
        config.embeddings_api_key = Some(SecretString::from("embed-key".to_string()));
        config.allow_private_endpoints = true;
        config.allow_insecure_localhost = true;
        let client = LlmClient::new(config).unwrap();
        let request = EmbeddingsRequest {
            model: "embed-1".to_string(),
            input: qwen_protocol::EmbeddingsInput::Single("hello".to_string()),
            dimensions: None,
        };
        let response = client.embed(&request).await.unwrap();
        assert_eq!(response.data.len(), 1);
        assert_eq!(response.data[0].embedding, vec![0.25, 0.5]);
        server.await.unwrap();
    }
}
