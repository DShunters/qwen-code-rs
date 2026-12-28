//! Built-in tools and their execution lifecycle.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use qwen_permissions::{ApprovalHandler, PermissionManager, PermissionRequest, Risk};
use qwen_sandbox::run_shell;
use qwen_types::{ToolDefinition, redact::redact_value};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Default per-tool timeout for shell execution.
pub const DEFAULT_SHELL_TIMEOUT: Duration = Duration::from_secs(300);
/// Default output truncation threshold in bytes.
pub const DEFAULT_TRUNCATE_THRESHOLD: usize = 32 * 1024;
/// Maximum file bytes read by `read_file`.
pub const MAX_READ_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum matches returned by glob/grep.
pub const MAX_SEARCH_RESULTS: usize = 500;

/// Shared tool execution context.
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// Workspace root (canonical path).
    pub workspace_root: PathBuf,
    /// Permission manager.
    pub permissions: Arc<PermissionManager>,
    /// Shell inactivity timeout.
    pub shell_timeout: Duration,
    /// Maximum captured shell output bytes.
    pub shell_max_output_bytes: usize,
    /// Optional output truncation threshold.
    pub truncate_threshold: Option<usize>,
}

impl ToolContext {
    /// Creates a tool context.
    pub const fn new(workspace_root: PathBuf, permissions: Arc<PermissionManager>) -> Self {
        Self {
            workspace_root,
            permissions,
            shell_timeout: DEFAULT_SHELL_TIMEOUT,
            shell_max_output_bytes: 256 * 1024,
            truncate_threshold: Some(DEFAULT_TRUNCATE_THRESHOLD),
        }
    }
}

/// Result returned to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// Result text.
    pub content: String,
    /// Whether the tool failed.
    pub is_error: bool,
}

impl ToolOutput {
    /// Successful result.
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
        }
    }

    /// Error result.
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }
}

/// Built-in tool registry.
#[derive(Debug, Clone)]
pub struct ToolRegistry {
    definitions: Vec<ToolDefinition>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    /// Creates the registry with all built-in tools.
    pub fn new() -> Self {
        Self {
            definitions: builtin_definitions(),
        }
    }

    /// Tool definitions filtered by permission allow/deny lists.
    pub fn definitions(&self, manager: &PermissionManager) -> Vec<ToolDefinition> {
        self.definitions
            .iter()
            .filter(|definition| manager.is_tool_allowed(&definition.name))
            .cloned()
            .collect()
    }

    /// Executes a tool by name with JSON arguments.
    pub async fn execute(
        &self,
        name: &str,
        arguments: &str,
        ctx: &ToolContext,
        approver: &dyn ApprovalHandler,
    ) -> ToolOutput {
        let parsed: Value = match serde_json::from_str(arguments) {
            Ok(value) => value,
            Err(error) => return ToolOutput::error(format!("invalid JSON arguments: {error}")),
        };
        let result = match name {
            "read_file" => tool_read_file(&parsed, ctx, approver).await,
            "write_file" => tool_write_file(&parsed, ctx, approver).await,
            "edit" => tool_edit(&parsed, ctx, approver).await,
            "glob" => tool_glob(&parsed, ctx, approver).await,
            "grep_search" => tool_grep(&parsed, ctx, approver).await,
            "list_dir" => tool_list_dir(&parsed, ctx, approver).await,
            "run_shell_command" => tool_shell(&parsed, ctx, approver).await,
            other => Err(format!("unknown tool: {other}")),
        };
        match result {
            Ok(output) => truncate_output(output, ctx.truncate_threshold),
            Err(error) => ToolOutput::error(error),
        }
    }
}

fn truncate_output(output: ToolOutput, threshold: Option<usize>) -> ToolOutput {
    let Some(limit) = threshold else {
        return output;
    };
    if output.content.len() <= limit {
        return output;
    }
    let mut content = output.content;
    let mut boundary = limit.min(content.len());
    while boundary > 0 && !content.is_char_boundary(boundary) {
        boundary -= 1;
    }
    content.truncate(boundary);
    content.push_str("\n...[output truncated]");
    ToolOutput {
        content,
        is_error: output.is_error,
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string argument '{key}'"))
}

async fn authorize(
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
    tool: &str,
    risk: Risk,
    action: String,
    target: Option<PathBuf>,
) -> Result<(), String> {
    let request = PermissionRequest {
        tool: tool.to_string(),
        risk,
        action,
        target,
    };
    let decision = ctx.permissions.authorize(&request, approver).await;
    if decision.is_allowed() {
        Ok(())
    } else {
        Err(match decision {
            qwen_permissions::PermissionDecision::Deny { reason } => {
                format!("permission denied: {reason}")
            }
            qwen_permissions::PermissionDecision::Allow => "permission denied".to_string(),
        })
    }
}

fn resolve(ctx: &ToolContext, raw: &str, must_exist: bool) -> Result<PathBuf, String> {
    ctx.permissions
        .resolve_path(Path::new(raw), must_exist)
        .map_err(|error| error.to_string())
}

async fn tool_read_file(
    args: &Value,
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
) -> Result<ToolOutput, String> {
    let raw_path = arg_str(args, "path")?;
    let path = resolve(ctx, raw_path, true)?;
    authorize(
        ctx,
        approver,
        "read_file",
        Risk::ReadOnly,
        format!("read {}", path.display()),
        Some(path.clone()),
    )
    .await?;
    let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err(format!("not a regular file: {}", path.display()));
    }
    if metadata.len() > MAX_READ_FILE_BYTES {
        return Err(format!(
            "file exceeds {MAX_READ_FILE_BYTES} bytes: {}",
            path.display()
        ));
    }
    let text =
        fs::read_to_string(&path).map_err(|error| format!("cannot read UTF-8 file: {error}"))?;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(2000, |value| value.clamp(1, 5000) as usize);
    use std::fmt::Write as _;
    let mut out = String::new();
    for (index, line) in text.lines().enumerate().skip(offset).take(limit) {
        let _ = writeln!(out, "{}: {}", index + 1, line);
    }
    if out.is_empty() {
        out.push_str("(empty)");
    }
    Ok(ToolOutput::ok(out))
}

async fn tool_write_file(
    args: &Value,
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
) -> Result<ToolOutput, String> {
    let raw_path = arg_str(args, "path")?;
    let content = arg_str(args, "content")?;
    let path = resolve(ctx, raw_path, false)?;
    authorize(
        ctx,
        approver,
        "write_file",
        Risk::Mutating,
        format!("write {} bytes to {}", content.len(), path.display()),
        Some(path.clone()),
    )
    .await?;
    if path.is_dir() {
        return Err(format!("target is a directory: {}", path.display()));
    }
    atomic_write(&path, content.as_bytes()).map_err(|error| error.to_string())?;
    Ok(ToolOutput::ok(format!(
        "wrote {} bytes to {}",
        content.len(),
        path.display()
    )))
}

async fn tool_edit(
    args: &Value,
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
) -> Result<ToolOutput, String> {
    let raw_path = arg_str(args, "path")?;
    let old_string = arg_str(args, "old_string")?;
    let new_string = arg_str(args, "new_string")?;
    let replace_all = args
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if old_string.is_empty() {
        return Err("old_string must not be empty".to_string());
    }
    let path = resolve(ctx, raw_path, true)?;
    authorize(
        ctx,
        approver,
        "edit",
        Risk::Mutating,
        format!("edit {}", path.display()),
        Some(path.clone()),
    )
    .await?;
    let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
    let occurrences = text.matches(old_string).count();
    if occurrences == 0 {
        return Err("old_string not found in file".to_string());
    }
    if occurrences > 1 && !replace_all {
        return Err(format!(
            "old_string occurs {occurrences} times; provide replace_all=true or a unique string"
        ));
    }
    let updated = if replace_all {
        text.replace(old_string, new_string)
    } else {
        text.replacen(old_string, new_string, 1)
    };
    atomic_write(&path, updated.as_bytes()).map_err(|error| error.to_string())?;
    Ok(ToolOutput::ok(format!(
        "replaced {occurrences} occurrence(s) in {}",
        path.display()
    )))
}

async fn tool_list_dir(
    args: &Value,
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
) -> Result<ToolOutput, String> {
    let raw = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let path = resolve(ctx, raw, true)?;
    authorize(
        ctx,
        approver,
        "list_dir",
        Risk::ReadOnly,
        format!("list {}", path.display()),
        Some(path.clone()),
    )
    .await?;
    if !path.is_dir() {
        return Err(format!("not a directory: {}", path.display()));
    }
    let mut entries: Vec<(String, bool)> = fs::read_dir(&path)
        .map_err(|error| error.to_string())?
        .filter_map(Result::ok)
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            (name, is_dir)
        })
        .collect();
    entries.sort();
    let mut out = String::new();
    for (name, is_dir) in entries.into_iter().take(1000) {
        out.push_str(&name);
        if is_dir {
            out.push('/');
        }
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("(empty)");
    }
    Ok(ToolOutput::ok(out))
}

async fn tool_glob(
    args: &Value,
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
) -> Result<ToolOutput, String> {
    let pattern = arg_str(args, "pattern")?;
    let raw_root = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let root = resolve(ctx, raw_root, true)?;
    authorize(
        ctx,
        approver,
        "glob",
        Risk::ReadOnly,
        format!("glob {pattern} in {}", root.display()),
        Some(root.clone()),
    )
    .await?;
    if !root.is_dir() {
        return Err(format!("glob root is not a directory: {}", root.display()));
    }
    let mut matches = Vec::new();
    walk_files(&root, &root, 0, &mut |relative| {
        if wildcard_match(pattern, &relative.to_string_lossy()) {
            matches.push(relative.to_string_lossy().into_owned());
            matches.len() < MAX_SEARCH_RESULTS
        } else {
            true
        }
    });
    matches.sort();
    if matches.is_empty() {
        Ok(ToolOutput::ok("(no matches)"))
    } else {
        Ok(ToolOutput::ok(matches.join("\n")))
    }
}

async fn tool_grep(
    args: &Value,
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
) -> Result<ToolOutput, String> {
    let pattern = arg_str(args, "pattern")?;
    if pattern.is_empty() || pattern.len() > 1024 {
        return Err("pattern must be 1-1024 bytes".to_string());
    }
    let raw_root = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let root = resolve(ctx, raw_root, true)?;
    authorize(
        ctx,
        approver,
        "grep_search",
        Risk::ReadOnly,
        format!("grep {pattern} in {}", root.display()),
        Some(root.clone()),
    )
    .await?;
    let case_sensitive = args
        .get("case_sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let regex_pattern = if case_sensitive {
        pattern.to_string()
    } else {
        format!("(?i){pattern}")
    };
    let regex =
        regex::Regex::new(&regex_pattern).map_err(|error| format!("invalid regex: {error}"))?;
    let mut matches: Vec<String> = Vec::new();
    if root.is_file() {
        search_file(&root, &root, &regex, &mut matches);
    } else {
        walk_files(&root, &root, 0, &mut |relative| {
            let full = root.join(relative);
            search_file(&full, relative, &regex, &mut matches);
            matches.len() < MAX_SEARCH_RESULTS
        });
    }
    if matches.is_empty() {
        Ok(ToolOutput::ok("(no matches)"))
    } else {
        Ok(ToolOutput::ok(matches.join("\n")))
    }
}

fn search_file(path: &Path, display_path: &Path, regex: &regex::Regex, out: &mut Vec<String>) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > MAX_READ_FILE_BYTES
    {
        return;
    }
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    if bytes.iter().take(4096).any(|b| *b == 0) {
        return;
    }
    let text = String::from_utf8_lossy(&bytes);
    for (index, line) in text.lines().enumerate() {
        if out.len() >= MAX_SEARCH_RESULTS {
            return;
        }
        if regex.is_match(line) {
            let display = qwen_types::terminal::truncate_chars(line, 300);
            out.push(format!(
                "{}:{}: {}",
                display_path.display(),
                index + 1,
                display
            ));
        }
    }
}

fn walk_files<F: FnMut(&Path) -> bool>(root: &Path, current: &Path, depth: usize, visit: &mut F) {
    const SKIP: &[&str] = &[".git", "node_modules", "target", ".qwen"];
    if depth > 32 {
        return;
    }
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        if metadata.is_dir() {
            if SKIP.contains(&name.as_str()) {
                continue;
            }
            walk_files(root, &path, depth + 1, visit);
        } else if metadata.is_file() {
            let relative = path.strip_prefix(root).unwrap_or(&path);
            if !visit(relative) {
                return;
            }
        }
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern_chars: Vec<char> = pattern.chars().collect();
    let text_chars: Vec<char> = text.chars().collect();
    let mut memo = BTreeMap::new();
    fn helper(
        pattern: &[char],
        text: &[char],
        i: usize,
        j: usize,
        memo: &mut BTreeMap<(usize, usize), bool>,
    ) -> bool {
        if let Some(result) = memo.get(&(i, j)) {
            return *result;
        }
        let result = if i == pattern.len() {
            j == text.len()
        } else if pattern[i] == '*' {
            if i + 1 < pattern.len() && pattern[i + 1] == '*' {
                // `**` matches any sequence including '/'.
                helper(pattern, text, i + 2, j, memo)
                    || (j < text.len() && helper(pattern, text, i, j + 1, memo))
            } else {
                helper(pattern, text, i + 1, j, memo)
                    || (j < text.len() && text[j] != '/' && helper(pattern, text, i, j + 1, memo))
            }
        } else if j < text.len() && (pattern[i] == '?' || pattern[i] == text[j]) {
            helper(pattern, text, i + 1, j + 1, memo)
        } else {
            false
        };
        memo.insert((i, j), result);
        result
    }
    // Handle `**/` meaning zero or more path segments.
    if pattern.contains("**/") {
        let stripped = pattern.replace("**/", "");
        if helper(&pattern_chars, &text_chars, 0, 0, &mut memo) {
            return true;
        }
        return wildcard_match(&stripped, text);
    }
    helper(&pattern_chars, &text_chars, 0, 0, &mut memo)
}

async fn tool_shell(
    args: &Value,
    ctx: &ToolContext,
    approver: &dyn ApprovalHandler,
) -> Result<ToolOutput, String> {
    let command = arg_str(args, "command")?;
    if command.trim().is_empty() || command.len() > 32_768 {
        return Err("command must be 1-32768 bytes".to_string());
    }
    authorize(
        ctx,
        approver,
        "run_shell_command",
        Risk::Execute,
        format!(
            "run shell command: {}",
            qwen_types::terminal::truncate_chars(command, 200)
        ),
        None,
    )
    .await?;
    let timeout_ms = args.get("timeout_ms").and_then(Value::as_u64);
    let timeout = timeout_ms.map_or(ctx.shell_timeout, |ms| {
        Duration::from_millis(ms.clamp(100, 600_000))
    });
    let output = run_shell(
        command,
        &ctx.workspace_root,
        BTreeMap::new(),
        timeout,
        ctx.shell_max_output_bytes,
        None,
    )
    .await
    .map_err(|error| error.to_string())?;
    use std::fmt::Write as _;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "exit_code: {}",
        output
            .exit_code
            .map_or_else(|| "timeout".to_string(), |code| code.to_string())
    );
    if output.timed_out {
        text.push_str("timed_out: true\n");
    }
    if output.truncated {
        text.push_str("output_truncated: true\n");
    }
    if !output.stdout.is_empty() {
        text.push_str("stdout:\n");
        text.push_str(&output.stdout);
        if !output.stdout.ends_with('\n') {
            text.push('\n');
        }
    }
    if !output.stderr.is_empty() {
        text.push_str("stderr:\n");
        text.push_str(&output.stderr);
        if !output.stderr.ends_with('\n') {
            text.push('\n');
        }
    }
    let output = ToolOutput {
        content: text,
        is_error: !output.success,
    };
    Ok(output)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to write through symlink",
        ));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map_or_else(|| "file".to_string(), |n| n.to_string_lossy().into_owned()),
        uuid::Uuid::new_v4()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let mut file = options.open(&temp)?;
    let result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn builtin_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "read_file".to_string(),
            description: "Read a UTF-8 file inside the workspace or additional directories."
                .to_string(),
            parameters: object_schema(
                json!({
                    "path": {"type": "string", "description": "File path relative to workspace or absolute within allowed roots."},
                    "offset": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 5000}
                }),
                &["path"],
            ),
        },
        ToolDefinition {
            name: "write_file".to_string(),
            description: "Write or overwrite a file within the workspace (requires permission)."
                .to_string(),
            parameters: object_schema(
                json!({
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                }),
                &["path", "content"],
            ),
        },
        ToolDefinition {
            name: "edit".to_string(),
            description: "Replace a string in an existing file (requires permission).".to_string(),
            parameters: object_schema(
                json!({
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                }),
                &["path", "old_string", "new_string"],
            ),
        },
        ToolDefinition {
            name: "glob".to_string(),
            description: "Find files matching a glob pattern (supports *, ?, **).".to_string(),
            parameters: object_schema(
                json!({
                    "pattern": {"type": "string"},
                    "path": {"type": "string"}
                }),
                &["pattern"],
            ),
        },
        ToolDefinition {
            name: "grep_search".to_string(),
            description: "Search text files with a regular expression.".to_string(),
            parameters: object_schema(
                json!({
                    "pattern": {"type": "string"},
                    "path": {"type": "string"},
                    "case_sensitive": {"type": "boolean"}
                }),
                &["pattern"],
            ),
        },
        ToolDefinition {
            name: "list_dir".to_string(),
            description: "List directory entries within allowed roots.".to_string(),
            parameters: object_schema(json!({"path": {"type": "string"}}), &[]),
        },
        ToolDefinition {
            name: "run_shell_command".to_string(),
            description:
                "Run a shell command in the workspace (requires approval unless bypass mode)."
                    .to_string(),
            parameters: object_schema(
                json!({
                    "command": {"type": "string"},
                    "timeout_ms": {"type": "integer", "minimum": 100, "maximum": 600_000}
                }),
                &["command"],
            ),
        },
    ]
}

/// Redacts arguments for audit/logging without exposing secrets.
pub fn redacted_arguments(arguments: &str) -> String {
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) => redact_value(&value).to_string(),
        Err(_) => "[non-JSON arguments]".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qwen_permissions::{AllowAllApprover, DenyAllApprover, PermissionConfig, PermissionMode};

    fn setup(mode: PermissionMode) -> (tempfile::TempDir, ToolContext, ToolRegistry) {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("hello.txt"), "hello world\nsecond line\n").unwrap();
        let manager = Arc::new(
            PermissionManager::new(&workspace, mode, PermissionConfig::default()).unwrap(),
        );
        let ctx = ToolContext::new(fs::canonicalize(&workspace).unwrap(), manager);
        (dir, ctx, ToolRegistry::new())
    }

    #[tokio::test]
    async fn read_write_edit_round_trip() {
        let (_dir, ctx, registry) = setup(PermissionMode::Auto);
        let out = registry
            .execute(
                "read_file",
                r#"{"path":"hello.txt"}"#,
                &ctx,
                &AllowAllApprover,
            )
            .await;
        assert!(!out.is_error);
        assert!(out.content.contains("hello world"));

        let out = registry
            .execute(
                "write_file",
                r#"{"path":"new.txt","content":"abc"}"#,
                &ctx,
                &AllowAllApprover,
            )
            .await;
        assert!(!out.is_error);
        let out = registry
            .execute(
                "edit",
                r#"{"path":"new.txt","old_string":"b","new_string":"B"}"#,
                &ctx,
                &AllowAllApprover,
            )
            .await;
        assert!(!out.is_error);
        assert_eq!(
            fs::read_to_string(ctx.workspace_root.join("new.txt")).unwrap(),
            "aBc"
        );
    }

    #[tokio::test]
    async fn removes_secrets_from_redacted_arguments() {
        let text = redacted_arguments(r#"{"api_key":"sk-1234567890abcdef","x":"ok"}"#);
        assert!(!text.contains("sk-1234567890abcdef"));
        assert!(text.contains("ok"));
    }

    #[tokio::test]
    async fn denies_outside_paths_and_denied_commands() {
        let (_dir, ctx, registry) = setup(PermissionMode::Default);
        let out = registry
            .execute(
                "read_file",
                r#"{"path":"../outside.txt"}"#,
                &ctx,
                &AllowAllApprover,
            )
            .await;
        assert!(out.is_error);

        let out = registry
            .execute(
                "run_shell_command",
                r#"{"command":"printf hi"}"#,
                &ctx,
                &DenyAllApprover,
            )
            .await;
        assert!(out.is_error);
        assert!(out.content.contains("permission denied"));
    }

    #[tokio::test]
    async fn glob_and_grep_work() {
        let (_dir, ctx, registry) = setup(PermissionMode::Auto);
        let out = registry
            .execute("glob", r#"{"pattern":"**/*.txt"}"#, &ctx, &AllowAllApprover)
            .await;
        assert!(!out.is_error);
        assert!(out.content.contains("hello.txt"));

        let out = registry
            .execute(
                "grep_search",
                r#"{"pattern":"second","path":"hello.txt"}"#,
                &ctx,
                &AllowAllApprover,
            )
            .await;
        assert!(!out.is_error);
        assert!(out.content.contains("second line"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_requires_approval_and_runs_with_allow_all() {
        let (_dir, ctx, registry) = setup(PermissionMode::Default);
        let out = registry
            .execute(
                "run_shell_command",
                r#"{"command":"printf approved"}"#,
                &ctx,
                &AllowAllApprover,
            )
            .await;
        assert!(!out.is_error);
        assert!(out.content.contains("approved"));

        let out = registry
            .execute(
                "run_shell_command",
                r#"{"command":"printf nope"}"#,
                &ctx,
                &DenyAllApprover,
            )
            .await;
        assert!(out.is_error);
        assert!(!out.content.contains("nope\n"));
    }
}
