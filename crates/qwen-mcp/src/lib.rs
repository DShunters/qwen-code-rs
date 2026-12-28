//! Model Context Protocol (MCP) stdio client with bounded JSON-RPC framing,
//! sanitized tool schemas, and validated outputs. Remote HTTP transports are
//! rejected fail-closed in this build.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use qwen_config::McpServerSettings;
use qwen_sandbox::sanitized_env;
use qwen_types::ToolDefinition;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

/// Maximum JSON-RPC line size from a server (4 MiB).
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum tool output text bytes returned to the model.
pub const MAX_TOOL_OUTPUT_BYTES: usize = 256 * 1024;
/// Maximum JSON nesting depth accepted from MCP.
pub const MAX_JSON_DEPTH: usize = 32;

/// MCP errors.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// Invalid configuration.
    #[error("invalid MCP configuration: {0}")]
    Config(String),
    /// Spawn/IO failure.
    #[error("MCP transport error: {0}")]
    Io(#[from] std::io::Error),
    /// Protocol/JSON failure.
    #[error("MCP protocol error: {0}")]
    Protocol(String),
    /// Request timed out.
    #[error("MCP request timed out")]
    Timeout,
    /// Server returned a JSON-RPC error.
    #[error("MCP server error {code}: {message}")]
    Rpc {
        /// JSON-RPC error code.
        code: i64,
        /// Error message.
        message: String,
    },
    /// Output failed validation.
    #[error("MCP output rejected: {0}")]
    InvalidOutput(String),
}

/// MCP tool descriptor.
#[derive(Debug, Clone)]
pub struct McpTool {
    /// Raw tool name from the server.
    pub name: String,
    /// Description.
    pub description: String,
    /// Sanitized JSON Schema.
    pub input_schema: Value,
}

/// Tool call result returned by an MCP server.
#[derive(Debug, Clone)]
pub struct McpToolResult {
    /// Text content joined from result blocks.
    pub content: String,
    /// Whether the server reported an error.
    pub is_error: bool,
}

/// Bounded JSON-RPC stdio client for one MCP server.
pub struct McpClient {
    name: String,
    child: Child,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    next_id: AtomicU64,
    timeout: Duration,
}

impl std::fmt::Debug for McpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpClient")
            .field("name", &self.name)
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

impl McpClient {
    /// Spawns and initializes an MCP stdio server.
    pub async fn connect(
        name: &str,
        config: &McpServerSettings,
        workspace: &Path,
        trusted: bool,
    ) -> Result<Self, McpError> {
        if config.disabled {
            return Err(McpError::Config("server is disabled".to_string()));
        }
        if config.url.is_some() || !config.headers.is_empty() {
            return Err(McpError::Config(
                "remote MCP transports (url/headers) are not implemented in this build".to_string(),
            ));
        }
        if !trusted && config.trust.as_deref() == Some("required") {
            return Err(McpError::Config(
                "server requires a trusted workspace".to_string(),
            ));
        }
        let command = config
            .command
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| McpError::Config("stdio server requires 'command'".to_string()))?;
        let workspace_canonical = std::fs::canonicalize(workspace).map_err(McpError::Io)?;
        let cwd = match &config.cwd {
            Some(raw) => {
                let path = PathBuf::from(raw);
                let path = if path.is_absolute() {
                    path
                } else {
                    workspace_canonical.join(path)
                };
                let canonical = std::fs::canonicalize(&path)?;
                if !canonical.starts_with(&workspace_canonical) {
                    return Err(McpError::Config(
                        "MCP cwd must remain inside the workspace".to_string(),
                    ));
                }
                canonical
            }
            None => workspace_canonical,
        };

        let mut env = BTreeMap::new();
        for (key, value) in &config.env {
            if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
                return Err(McpError::Config("invalid MCP env entry".to_string()));
            }
            env.insert(key.clone(), value.clone());
        }
        let mut child_command = Command::new(command);
        child_command
            .args(&config.args)
            .current_dir(&cwd)
            .env_clear()
            .envs(sanitized_env(&env))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = child_command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::Protocol("missing stdin pipe".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::Protocol("missing stdout pipe".to_string()))?;
        let client = Self {
            name: name.to_string(),
            child,
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            next_id: AtomicU64::new(1),
            timeout: Duration::from_secs(config.timeout.unwrap_or(30).clamp(1, 600)),
        };
        client.initialize().await?;
        Ok(client)
    }

    /// Server name.
    pub fn name(&self) -> &str {
        &self.name
    }

    async fn initialize(&self) -> Result<(), McpError> {
        let _ = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "qwen-code-rs", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        self.notify("notifications/initialized", json!({})).await?;
        Ok(())
    }

    /// Lists tools exposed by this server.
    pub async fn list_tools(&self) -> Result<Vec<McpTool>, McpError> {
        let result = self.request("tools/list", json!({})).await?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| McpError::Protocol("tools/list result missing 'tools'".to_string()))?;
        if tools.len() > 512 {
            return Err(McpError::Protocol(
                "server advertised too many tools".to_string(),
            ));
        }
        let mut parsed = Vec::new();
        for tool in tools {
            let name = tool
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| McpError::Protocol("tool missing name".to_string()))?;
            if name.is_empty() || name.len() > 128 {
                return Err(McpError::Protocol("invalid tool name length".to_string()));
            }
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(4096)
                .collect::<String>();
            let schema = tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            let input_schema = sanitize_schema(schema)?;
            parsed.push(McpTool {
                name: sanitize_identifier(name),
                description,
                input_schema,
            });
        }
        Ok(parsed)
    }

    /// Calls a tool on this server.
    pub async fn call_tool(
        &self,
        tool: &str,
        arguments: &Value,
    ) -> Result<McpToolResult, McpError> {
        if !arguments.is_object() {
            return Err(McpError::InvalidOutput(
                "tool arguments must be a JSON object".to_string(),
            ));
        }
        let result = self
            .request("tools/call", json!({"name": tool, "arguments": arguments}))
            .await?;
        parse_tool_result(&result)
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let mut line = serde_json::to_string(&message)
            .map_err(|error| McpError::Protocol(error.to_string()))?;
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        drop(stdin);
        Ok(())
    }

    #[allow(clippy::significant_drop_tightening)]
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut line = serde_json::to_string(&message)
            .map_err(|error| McpError::Protocol(error.to_string()))?;
        line.push('\n');
        {
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
            drop(stdin);
        }
        let deadline = tokio::time::Instant::now() + self.timeout;
        let mut stdout = self.stdout.lock().await;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(McpError::Timeout);
            }
            let mut line = String::new();
            let read = tokio::time::timeout(remaining, stdout.read_line(&mut line))
                .await
                .map_err(|_| McpError::Timeout)??;
            if read == 0 {
                return Err(McpError::Protocol("MCP server closed stdout".to_string()));
            }
            if line.len() > MAX_LINE_BYTES {
                return Err(McpError::Protocol(
                    "MCP response line too large".to_string(),
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(trimmed)
                .map_err(|error| McpError::Protocol(error.to_string()))?;
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown MCP error")
                    .to_string();
                return Err(McpError::Rpc { code, message });
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// Validates nesting depth and size of external JSON.
pub fn validate_json_limits(value: &Value) -> Result<(), McpError> {
    fn check(value: &Value, depth: usize) -> Result<(), McpError> {
        if depth > MAX_JSON_DEPTH {
            return Err(McpError::InvalidOutput("JSON nesting too deep".to_string()));
        }
        match value {
            Value::Object(map) => {
                if map.len() > 10_000 {
                    return Err(McpError::InvalidOutput("JSON object too large".to_string()));
                }
                for item in map.values() {
                    check(item, depth + 1)?;
                }
            }
            Value::Array(items) => {
                if items.len() > 10_000 {
                    return Err(McpError::InvalidOutput("JSON array too large".to_string()));
                }
                for item in items {
                    check(item, depth + 1)?;
                }
            }
            Value::String(text) if text.len() > MAX_TOOL_OUTPUT_BYTES => {
                return Err(McpError::InvalidOutput("JSON string too large".to_string()));
            }
            _ => {}
        }
        Ok(())
    }
    check(value, 0)
}

/// Sanitizes an MCP tool JSON schema, bounding size/depth and forcing object type.
pub fn sanitize_schema(schema: Value) -> Result<Value, McpError> {
    validate_json_limits(&schema)?;
    let mut schema = match schema {
        Value::Object(map) => Value::Object(map),
        _ => {
            return Err(McpError::InvalidOutput(
                "tool schema must be an object".to_string(),
            ));
        }
    };
    if let Some(map) = schema.as_object_mut() {
        map.remove("$schema");
        map.remove("$id");
        map.entry("type".to_string())
            .or_insert_with(|| json!("object"));
        map.entry("properties".to_string())
            .or_insert_with(|| json!({}));
        if map.get("type") != Some(&json!("object")) {
            return Err(McpError::InvalidOutput(
                "tool schema type must be object".to_string(),
            ));
        }
        if let Some(description) = map.get("description").and_then(Value::as_str) {
            let limited: String = description.chars().take(2048).collect();
            map.insert("description".to_string(), Value::String(limited));
        }
    }
    Ok(schema)
}

fn sanitize_identifier(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(128)
        .collect()
}

fn parse_tool_result(result: &Value) -> Result<McpToolResult, McpError> {
    validate_json_limits(result)?;
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts = Vec::new();
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for item in content {
            match item.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        parts.push(text.to_string());
                    }
                }
                Some(other) => parts.push(format!("[{other} content omitted]")),
                None => {}
            }
        }
    } else if let Some(structured) = result.get("structuredContent") {
        parts.push(
            serde_json::to_string(structured)
                .map_err(|error| McpError::Protocol(error.to_string()))?,
        );
    }
    let mut content = parts.join("\n");
    if content.len() > MAX_TOOL_OUTPUT_BYTES {
        content.truncate(MAX_TOOL_OUTPUT_BYTES);
        content.push_str("\n...[truncated]");
    }
    Ok(McpToolResult { content, is_error })
}

/// Connected MCP servers and their exposed tools.
#[derive(Default)]
pub struct McpManager {
    servers: BTreeMap<String, ClientEntry>,
}

struct ClientEntry {
    client: McpClient,
    tools: Vec<McpTool>,
}

impl McpManager {
    /// Connects to configured stdio MCP servers; failures are collected as diagnostics.
    pub async fn connect_all(
        configs: &BTreeMap<String, McpServerSettings>,
        workspace: &Path,
        trusted: bool,
    ) -> (Self, Vec<String>) {
        let mut manager = Self::default();
        let mut diagnostics = Vec::new();
        for (name, config) in configs {
            if config.disabled {
                continue;
            }
            let valid_name = !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
            if !valid_name {
                diagnostics.push(format!("MCP server name '{name}' is invalid; skipped"));
                continue;
            }
            match McpClient::connect(name, config, workspace, trusted).await {
                Ok(client) => match client.list_tools().await {
                    Ok(tools) => {
                        manager.servers.insert(
                            name.clone(),
                            ClientEntry {
                                client,
                                tools: tools
                                    .into_iter()
                                    .filter(|tool| {
                                        (config.include_tools.is_empty()
                                            || config.include_tools.contains(&tool.name))
                                            && !config.exclude_tools.contains(&tool.name)
                                    })
                                    .collect(),
                            },
                        );
                    }
                    Err(error) => {
                        diagnostics.push(format!("MCP server '{name}' tools/list failed: {error}"));
                    }
                },
                Err(error) => {
                    diagnostics.push(format!("MCP server '{name}' failed to start: {error}"));
                }
            }
        }
        (manager, diagnostics)
    }

    /// Returns true if no servers are connected.
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }

    /// Tool names available from connected servers.
    pub fn tool_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for (server, entry) in &self.servers {
            for tool in &entry.tools {
                names.push(qualified_name(server, &tool.name));
            }
        }
        names
    }

    /// Converts MCP tools into model tool definitions.
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = Vec::new();
        for (server, entry) in &self.servers {
            for tool in &entry.tools {
                definitions.push(ToolDefinition {
                    name: qualified_name(server, &tool.name),
                    description: format!("[MCP {}] {}", server, tool.description),
                    parameters: tool.input_schema.clone(),
                });
            }
        }
        definitions
    }

    /// Calls a qualified MCP tool (`mcp__<server>__<tool>`).
    pub async fn call(
        &self,
        qualified: &str,
        arguments: &Value,
    ) -> Result<McpToolResult, McpError> {
        let (server, tool) = parse_qualified_name(qualified)
            .ok_or_else(|| McpError::Config(format!("invalid MCP tool name: {qualified}")))?;
        let entry = self
            .servers
            .get(server)
            .ok_or_else(|| McpError::Config(format!("unknown MCP server: {server}")))?;
        let known = entry.tools.iter().any(|candidate| candidate.name == tool);
        if !known {
            return Err(McpError::Config(format!(
                "unknown MCP tool: {tool} on server {server}"
            )));
        }
        entry.client.call_tool(tool, arguments).await
    }

    /// Called once per server connection to satisfy clippy about unused field reads.
    pub fn server_count(&self) -> usize {
        self.servers.len()
    }
}

/// Builds a qualified MCP tool name.
pub fn qualified_name(server: &str, tool: &str) -> String {
    format!("mcp__{server}__{tool}")
}

fn parse_qualified_name(qualified: &str) -> Option<(&str, &str)> {
    let rest = qualified.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some((server, tool))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_sanitizer_bounds_and_forces_object() {
        let schema = json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": "object",
            "properties": {"a": {"type": "string"}},
            "description": "x".repeat(5000)
        });
        let sanitized = sanitize_schema(schema).unwrap();
        assert!(sanitized.get("$schema").is_none());
        assert!(sanitized["description"].as_str().unwrap().len() <= 2048);
        assert!(sanitize_schema(json!({"type": "string"})).is_err());
    }

    #[test]
    fn parses_tool_results_and_rejects_deep_json() {
        let result = json!({
            "content": [
                {"type": "text", "text": "hello"},
                {"type": "image", "data": "..."}
            ],
            "isError": false
        });
        let parsed = parse_tool_result(&result).unwrap();
        assert!(parsed.content.contains("hello"));
        assert!(parsed.content.contains("image content omitted"));
        let mut deep = json!({});
        for _ in 0..40 {
            deep = json!({"a": deep});
        }
        assert!(validate_json_limits(&deep).is_err());
    }

    #[test]
    fn qualified_names_round_trip() {
        assert_eq!(qualified_name("srv", "read"), "mcp__srv__read");
        assert_eq!(
            parse_qualified_name("mcp__srv__read"),
            Some(("srv", "read"))
        );
        assert!(parse_qualified_name("bad").is_none());
    }
}
