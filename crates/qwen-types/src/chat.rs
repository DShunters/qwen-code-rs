//! Chat, tool-call, and permission-mode domain types.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Conversation message role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// System/developer instructions.
    System,
    /// End-user input.
    User,
    /// Model response.
    Assistant,
    /// Tool execution result.
    Tool,
}

/// Model-requested tool invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Provider-assigned call identifier.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Raw JSON arguments string (validated by the executor).
    pub arguments: String,
}

/// A single conversation message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Message role.
    pub role: Role,
    /// Text content, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Tool calls requested by an assistant message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Identifier of the tool call this tool message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Optional tool name on a tool result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Message {
    /// Creates a system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    /// Creates a user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    /// Creates an assistant message.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    /// Creates an assistant tool-call message.
    pub const fn assistant_tool_calls(content: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content,
            tool_calls,
            tool_call_id: None,
            name: None,
        }
    }

    /// Creates a tool result message.
    pub fn tool(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
        }
    }
}

/// Tool declaration exposed to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Tool name.
    pub name: String,
    /// Human/model-readable description.
    pub description: String,
    /// JSON Schema describing tool arguments.
    pub parameters: serde_json::Value,
}

/// Token usage reported by a provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens.
    #[serde(default)]
    pub prompt_tokens: u64,
    /// Completion tokens.
    #[serde(default)]
    pub completion_tokens: u64,
    /// Total tokens.
    #[serde(default)]
    pub total_tokens: u64,
}

impl Usage {
    /// Adds another usage record into this one.
    pub const fn add(&mut self, other: Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(other.completion_tokens);
        self.total_tokens = if other.total_tokens == 0 {
            self.total_tokens
                .saturating_add(other.prompt_tokens.saturating_add(other.completion_tokens))
        } else {
            self.total_tokens.saturating_add(other.total_tokens)
        };
    }
}

/// Permission mode for tool execution.
///
/// Canonical wire values match Qwen Code's CLI options. Aliases such as `yolo`
/// are accepted when parsing but serialized using canonical snake_case names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Ask before mutating/executing actions (default).
    #[default]
    Default,
    /// Read-only planning mode.
    Plan,
    /// Automatic decisions inside trusted workspace bounds.
    Auto,
    /// Skip permission prompts (dangerous, opt-in).
    BypassPermissions,
    /// Accept file edits without prompting; still ask for shell.
    AcceptEdits,
    /// Never prompt; unapproved actions are denied.
    DontAsk,
}

impl PermissionMode {
    /// Canonical string form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
            Self::Auto => "auto",
            Self::BypassPermissions => "bypass_permissions",
            Self::AcceptEdits => "accept_edits",
            Self::DontAsk => "dont_ask",
        }
    }

    /// All canonical values accepted on the CLI.
    pub const fn all() -> &'static [&'static str] {
        &[
            "default",
            "plan",
            "auto",
            "bypass_permissions",
            "accept_edits",
            "dont_ask",
        ]
    }
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error parsing a permission mode.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid permission mode: {0}")]
pub struct PermissionModeParseError(pub String);

impl FromStr for PermissionMode {
    type Err = PermissionModeParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let normalized = value.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "default" => Ok(Self::Default),
            "plan" => Ok(Self::Plan),
            "auto" => Ok(Self::Auto),
            "bypass_permissions" | "yolo" | "dangerously_skip_permissions" => {
                Ok(Self::BypassPermissions)
            }
            "accept_edits" | "auto_edit" | "acceptedits" => Ok(Self::AcceptEdits),
            "dont_ask" | "dontask" => Ok(Self::DontAsk),
            _ => Err(PermissionModeParseError(value.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_aliases() {
        assert_eq!(
            "yolo".parse::<PermissionMode>().unwrap(),
            PermissionMode::BypassPermissions
        );
        assert_eq!(
            "accept-edits".parse::<PermissionMode>().unwrap(),
            PermissionMode::AcceptEdits
        );
        assert!("bogus".parse::<PermissionMode>().is_err());
    }

    #[test]
    fn usage_adds() {
        let mut usage = Usage::default();
        usage.add(Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
        });
        usage.add(Usage {
            prompt_tokens: 2,
            completion_tokens: 3,
            total_tokens: 0,
        });
        assert_eq!(usage.total_tokens, 20);
    }
}
