//! Test fixtures and local mock OpenAI-compatible SSE provider servers.
//!
//! Tests must never call real LLM or internet endpoints; mock servers bind to
//! loopback ephemeral ports only.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

/// A temp workspace + user config directory pair.
#[derive(Debug)]
pub struct TempEnvironment {
    _dir: tempfile::TempDir,
    /// Workspace directory (canonical).
    pub workspace: PathBuf,
    /// User config directory.
    pub config_dir: PathBuf,
}

impl TempEnvironment {
    /// Creates a temp environment with `workspace` and `config` directories.
    pub fn new() -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let workspace = dir.path().join("workspace");
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&workspace)?;
        std::fs::create_dir_all(&config_dir)?;
        let workspace = std::fs::canonicalize(&workspace).unwrap_or(workspace);
        Ok(Self {
            _dir: dir,
            workspace,
            config_dir,
        })
    }

    /// Writes a file relative to the workspace.
    pub fn write_file(&self, relative: &str, content: &str) -> std::io::Result<()> {
        let path = self.workspace.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)
    }

    /// Writes a settings JSON file in the user config directory.
    pub fn write_user_settings(&self, json: &str) -> std::io::Result<()> {
        std::fs::write(self.config_dir.join("settings.json"), json)
    }
}

/// One scripted mock provider turn.
#[derive(Debug, Clone)]
pub struct MockTurn {
    /// SSE `data:` payload strings (without the `data: ` prefix).
    pub events: Vec<String>,
    /// Optional HTTP error status (instead of streaming).
    pub error_status: Option<u16>,
    /// Optional error body.
    pub error_body: Option<String>,
}

impl MockTurn {
    /// Text content deltas followed by `[DONE]`.
    pub fn text(deltas: &[&str]) -> Self {
        let mut events = Vec::new();
        for delta in deltas {
            events
                .push(serde_json::json!({"choices": [{"delta": {"content": delta}}]}).to_string());
        }
        Self {
            events,
            error_status: None,
            error_body: None,
        }
    }

    /// A text delta plus a complete tool call.
    pub fn tool_call(name: &str, call_id: &str, arguments: &str) -> Self {
        let mut events = Vec::new();
        events.push(
            serde_json::json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": call_id,
                            "function": {"name": name, "arguments": arguments}
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            })
            .to_string(),
        );
        Self {
            events,
            error_status: None,
            error_body: None,
        }
    }

    /// Error response.
    pub fn error(status: u16, body: &str) -> Self {
        Self {
            events: Vec::new(),
            error_status: Some(status),
            error_body: Some(body.to_string()),
        }
    }
}

/// Running mock provider server.
pub struct MockProvider {
    /// Base URL including `/v1` path segment.
    pub base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl MockProvider {
    /// Starts a loopback server that answers `turns.len()` sequential requests.
    pub async fn start(turns: Vec<MockTurn>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_clone = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            for turn in turns {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let request_body = read_http_request(&mut socket).await;
                if let Ok(mut guard) = requests_clone.try_lock() {
                    guard.push(request_body);
                } else {
                    requests_clone.lock().await.push(request_body);
                }
                if let Some(status) = turn.error_status {
                    let body = turn.error_body.unwrap_or_default();
                    let response = format!(
                        "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                } else {
                    let mut response = String::from(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                    );
                    for event in &turn.events {
                        response.push_str("data: ");
                        response.push_str(event);
                        response.push_str("\n\n");
                    }
                    response.push_str("data: [DONE]\n\n");
                    let _ = socket.write_all(response.as_bytes()).await;
                }
                let _ = socket.shutdown().await;
            }
        });
        Ok(Self {
            base_url: format!("http://127.0.0.1:{}/v1", addr.port()),
            requests,
            handle,
        })
    }

    /// Captured request bodies (headers + body).
    pub async fn requests(&self) -> Vec<String> {
        self.requests.lock().await.clone()
    }

    /// Waits for the server task to finish.
    pub async fn finish(self) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.handle).await;
    }
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    while let Ok(read) = socket.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        request.extend_from_slice(&buffer[..read]);
        if let Some(index) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&request[..index]).to_ascii_lowercase();
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if request.len() >= index + 4 + content_length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&request).into_owned()
}

/// Returns the path to a fixture file under `fixtures/`.
pub fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}
