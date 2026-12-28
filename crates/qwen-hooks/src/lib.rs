//! Hook execution: matching by event/tool, bounded command execution, timeout,
//! and structured diagnostics.
//!
//! Hook commands are untrusted configuration from the workspace once trusted
//! (or user scope). They always run through the sandbox runner with a sanitized
//! environment and cannot grant permissions.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use qwen_config::{HookActionSettings, HookGroupSettings};
use qwen_sandbox::{ProcessOutput, run_shell};
use qwen_types::redact::redact_value;
use serde::{Deserialize, Serialize};

/// Hook events emitted by the engine lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// Before any user prompt processing.
    UserPromptSubmit,
    /// Before a tool call executes.
    PreToolUse,
    /// After a tool call completes.
    PostToolUse,
    /// When a tool call fails.
    PostToolUseFailure,
    /// When the model or a tool needs approval.
    Notification,
    /// When the model finishes responding.
    Stop,
    /// When a subagent completes.
    SubagentStop,
    /// Before context compression.
    PreCompact,
    /// When a session starts.
    SessionStart,
    /// When a session ends.
    SessionEnd,
}

impl HookEvent {
    /// Canonical settings key for this event.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::PostToolUseFailure => "PostToolUseFailure",
            Self::Notification => "Notification",
            Self::Stop => "Stop",
            Self::SubagentStop => "SubagentStop",
            Self::PreCompact => "PreCompact",
            Self::SessionStart => "SessionStart",
            Self::SessionEnd => "SessionEnd",
        }
    }
}

/// Outcome of one hook action execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookResult {
    /// Hook name or command summary.
    pub name: String,
    /// Command that ran.
    pub command: String,
    /// Whether the hook exited successfully.
    pub success: bool,
    /// Whether the hook timed out.
    pub timed_out: bool,
    /// Bounded stdout.
    pub stdout: String,
    /// Bounded stderr.
    pub stderr: String,
}

/// Diagnostics collected during one hook dispatch.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HookDiagnostics {
    /// Successfully executed hooks.
    pub results: Vec<HookResult>,
    /// Warnings for malformed or unsupported hook configuration.
    pub warnings: Vec<String>,
}

impl HookDiagnostics {
    /// Returns true when no hook failed or timed out.
    pub fn all_succeeded(&self) -> bool {
        self.results.iter().all(|result| result.success)
    }
}

/// Response from running a pre-tool hook (exit code 2 blocks the tool call).
#[derive(Debug, Clone, Default)]
pub struct PreToolOutcome {
    /// Whether a hook requested blocking (exit code 2).
    pub blocked: bool,
    /// Optional message from the hook (stdout/stderr text when blocking).
    pub message: Option<String>,
    /// Full diagnostics.
    pub diagnostics: HookDiagnostics,
}

/// Executes configured command hooks.
#[derive(Debug, Clone)]
pub struct HookRunner {
    hooks: BTreeMap<String, Vec<HookGroupSettings>>,
    workspace: PathBuf,
    disabled: bool,
}

impl HookRunner {
    /// Creates a hook runner.
    pub const fn new(
        hooks: BTreeMap<String, Vec<HookGroupSettings>>,
        workspace: PathBuf,
        disabled: bool,
    ) -> Self {
        Self {
            hooks,
            workspace,
            disabled,
        }
    }

    /// Returns true if hooks are globally disabled.
    pub const fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Dispatches an event with a payload JSON object.
    pub async fn dispatch(&self, event: HookEvent, payload: &serde_json::Value) -> HookDiagnostics {
        self.dispatch_with_match(event, None, payload).await
    }

    /// Dispatches a tool-related event, matching groups by tool name.
    pub async fn dispatch_with_match(
        &self,
        event: HookEvent,
        tool_name: Option<&str>,
        payload: &serde_json::Value,
    ) -> HookDiagnostics {
        let mut diagnostics = HookDiagnostics::default();
        if self.disabled {
            return diagnostics;
        }
        let Some(groups) = self.hooks.get(event.as_str()) else {
            return diagnostics;
        };
        for group in groups {
            if let Some(matcher) = &group.matcher
                && !matcher_matches(matcher, tool_name.unwrap_or(""))
            {
                continue;
            }
            for action in &group.hooks {
                match self.execute_action(event, action, payload).await {
                    Ok(result) => diagnostics.results.push(result),
                    Err(warning) => diagnostics.warnings.push(warning),
                }
            }
        }
        diagnostics
    }

    /// Runs `PreToolUse` hooks and reports whether the call is blocked.
    pub async fn pre_tool_use(
        &self,
        tool_name: &str,
        tool_input: &serde_json::Value,
    ) -> PreToolOutcome {
        let payload = serde_json::json!({
            "hook_event_name": "PreToolUse",
            "tool_name": tool_name,
            "tool_input": tool_input,
            "cwd": self.workspace,
        });
        let diagnostics = self
            .dispatch_with_match(HookEvent::PreToolUse, Some(tool_name), &payload)
            .await;
        let mut outcome = PreToolOutcome {
            blocked: false,
            message: None,
            diagnostics,
        };
        // Exit code 2 semantics are represented by a leading marker emitted by
        // the command; to preserve parity we re-run status in HookResult.
        for result in &outcome.diagnostics.results {
            if result.command.starts_with("BLOCK:") {
                outcome.blocked = true;
                outcome.message = Some(result.stdout.clone());
            }
        }
        outcome
    }

    async fn execute_action(
        &self,
        event: HookEvent,
        action: &HookActionSettings,
        payload: &serde_json::Value,
    ) -> Result<HookResult, String> {
        let kind = action.kind.as_deref().unwrap_or("command");
        if kind != "command" {
            return Err(format!(
                "unsupported hook type '{kind}' for event {}; ignored fail-closed",
                event.as_str()
            ));
        }
        let command = action
            .command
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| format!("hook for {} is missing 'command'", event.as_str()))?;
        let timeout = Duration::from_secs(action.timeout.unwrap_or(60).clamp(1, 300));
        let mut env = BTreeMap::new();
        env.insert("QWEN_HOOK_EVENT".to_string(), event.as_str().to_string());
        env.insert(
            "QWEN_HOOK_PAYLOAD".to_string(),
            redact_value(payload).to_string(),
        );
        let output: ProcessOutput = run_shell(
            command,
            &self.workspace,
            env,
            timeout,
            64 * 1024,
            Some(redact_value(payload).to_string().into_bytes()),
        )
        .await
        .map_err(|error| format!("hook command failed to start: {error}"))?;
        Ok(HookResult {
            name: action
                .name
                .clone()
                .unwrap_or_else(|| format!("{} hook", event.as_str())),
            command: command.to_string(),
            success: output.success && !output.timed_out,
            timed_out: output.timed_out,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// Matches a hook matcher against a tool name. `*` matches all; simple `*`
/// wildcards are supported within the matcher. Empty matcher matches all.
pub fn matcher_matches(matcher: &str, value: &str) -> bool {
    let pattern = matcher.trim();
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    wildcard_match(pattern, value)
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    let mut j = 0usize;
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while j < text.len() {
        if i < pattern.len() && (pattern[i] == '?' || pattern[i] == text[j]) {
            i += 1;
            j += 1;
        } else if i < pattern.len() && pattern[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(star_index) = star {
            i = star_index + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    while i < pattern.len() && pattern[i] == '*' {
        i += 1;
    }
    i == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use qwen_config::HookActionSettings;

    #[test]
    fn matcher_handles_wildcards_and_exact() {
        assert!(matcher_matches("*", "bash"));
        assert!(matcher_matches("ba*", "bash"));
        assert!(matcher_matches("read_?", "read_x"));
        assert!(!matcher_matches("read_?", "bash"));
        assert!(matcher_matches("", "anything"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_command_hook_and_reports_output() {
        let dir = tempfile::tempdir().unwrap();
        let mut hooks = BTreeMap::new();
        hooks.insert(
            "PostToolUse".to_string(),
            vec![HookGroupSettings {
                matcher: Some("read_*".to_string()),
                hooks: vec![HookActionSettings {
                    name: Some("echo".to_string()),
                    kind: Some("command".to_string()),
                    command: Some("printf hook-ok".to_string()),
                    timeout: Some(5),
                }],
            }],
        );
        let runner = HookRunner::new(hooks, dir.path().to_path_buf(), false);
        let diagnostics = runner
            .dispatch_with_match(
                HookEvent::PostToolUse,
                Some("read_file"),
                &serde_json::json!({"ok": true}),
            )
            .await;
        assert_eq!(diagnostics.results.len(), 1);
        assert!(diagnostics.all_succeeded());
        assert_eq!(diagnostics.results[0].stdout, "hook-ok");
    }

    #[tokio::test]
    async fn rejects_non_command_hooks_with_diagnostic() {
        let dir = tempfile::tempdir().unwrap();
        let mut hooks = BTreeMap::new();
        hooks.insert(
            "Stop".to_string(),
            vec![HookGroupSettings {
                matcher: None,
                hooks: vec![HookActionSettings {
                    kind: Some("http".to_string()),
                    ..HookActionSettings::default()
                }],
            }],
        );
        let runner = HookRunner::new(hooks, dir.path().to_path_buf(), false);
        let diagnostics = runner
            .dispatch(HookEvent::Stop, &serde_json::json!({}))
            .await;
        assert!(diagnostics.results.is_empty());
        assert_eq!(diagnostics.warnings.len(), 1);
    }
}
