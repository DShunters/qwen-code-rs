//! Agent definitions, registry, plan-mode state, and attachment sanitization.

use std::collections::BTreeMap;

use qwen_resource::{AgentDefinition, ResourceOptions, ResourceSnapshot, load_agents};
use serde::{Deserialize, Serialize};

/// Maximum attachment size accepted into a prompt (256 KiB).
pub const MAX_ATTACHMENT_BYTES: usize = 256 * 1024;

/// Agent errors.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// Unknown agent name.
    #[error("unknown agent '{0}'")]
    Unknown(String),
    /// Invalid attachment.
    #[error("invalid attachment '{name}': {reason}")]
    InvalidAttachment {
        /// Attachment name.
        name: String,
        /// Reason.
        reason: String,
    },
}

/// One attachment included with a user prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Display name / path.
    pub name: String,
    /// Text content.
    pub content: String,
    /// Whether content was truncated.
    pub truncated: bool,
}

/// Loads and sanitizes a text attachment, bounded by size.
pub fn load_attachment(name: &str, content: &str) -> Result<Attachment, AgentError> {
    if content.len() > MAX_ATTACHMENT_BYTES {
        let mut end = MAX_ATTACHMENT_BYTES;
        while end > 0 && !content.is_char_boundary(end) {
            end -= 1;
        }
        return Ok(Attachment {
            name: name.to_string(),
            content: content[..end].to_string(),
            truncated: true,
        });
    }
    Ok(Attachment {
        name: name.to_string(),
        content: content.to_string(),
        truncated: false,
    })
}

/// Registry of agent definitions by name.
#[derive(Debug, Clone, Default)]
pub struct AgentRegistry {
    agents: BTreeMap<String, AgentDefinition>,
    diagnostics: Vec<String>,
}

impl AgentRegistry {
    /// Loads agents from `qwen-resource` and builds a registry.
    pub fn load(options: &ResourceOptions) -> Self {
        let snapshot: ResourceSnapshot<AgentDefinition> = load_agents(options);
        let diagnostics = snapshot
            .errors
            .into_iter()
            .map(|error| format!("{}: {}", error.path, error.message))
            .collect();
        let mut registry = Self::from_agents(snapshot.items);
        registry.diagnostics = diagnostics;
        registry
    }

    /// Builds a registry from definitions; later entries override earlier ones.
    pub fn from_agents(agents: Vec<AgentDefinition>) -> Self {
        let mut map = BTreeMap::new();
        for agent in agents {
            map.insert(agent.name.to_ascii_lowercase(), agent);
        }
        Self {
            agents: map,
            diagnostics: Vec::new(),
        }
    }

    /// Looks up an agent by name (case-insensitive).
    pub fn get(&self, name: &str) -> Result<&AgentDefinition, AgentError> {
        self.agents
            .get(&name.to_ascii_lowercase())
            .ok_or_else(|| AgentError::Unknown(name.to_string()))
    }

    /// Lists known agent names.
    pub fn names(&self) -> Vec<&str> {
        self.agents
            .values()
            .map(|agent| agent.name.as_str())
            .collect()
    }

    /// Non-fatal discovery diagnostics.
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }
}

/// Plan-mode state: tracks whether mutations are prohibited and records the plan.
#[derive(Debug, Clone, Default)]
pub struct PlanState {
    active: bool,
    plan: Vec<String>,
}

impl PlanState {
    /// Creates plan state, optionally active.
    pub const fn new(active: bool) -> Self {
        Self {
            active,
            plan: Vec::new(),
        }
    }

    /// Whether plan mode is active.
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Enables or disables plan mode.
    pub const fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    /// Records a plan item.
    pub fn add_item(&mut self, item: impl Into<String>) {
        if self.plan.len() < 100 {
            self.plan.push(item.into());
        }
    }

    /// Returns recorded plan items.
    pub fn items(&self) -> &[String] {
        &self.plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qwen_resource::ResourceSource;

    #[test]
    fn registry_overrides_and_lookup() {
        let agent = |name: &str, body: &str| AgentDefinition {
            name: name.to_string(),
            description: "d".to_string(),
            body: body.to_string(),
            model: None,
            tools: Vec::new(),
            path: "/tmp/a.md".to_string(),
            source: ResourceSource::User,
        };
        let registry =
            AgentRegistry::from_agents(vec![agent("Review", "v1"), agent("review", "v2")]);
        assert_eq!(registry.get("REVIEW").unwrap().body, "v2");
        assert!(registry.get("missing").is_err());
    }

    #[test]
    fn attachments_truncate_safely() {
        let big = "a".repeat(MAX_ATTACHMENT_BYTES + 100);
        let attachment = load_attachment("big", &big).unwrap();
        assert!(attachment.truncated);
        assert!(attachment.content.len() <= MAX_ATTACHMENT_BYTES);
        let multi = "ж".repeat(MAX_ATTACHMENT_BYTES);
        let attachment = load_attachment("utf8", &multi).unwrap();
        assert!(attachment.truncated);
        assert!(attachment.content.chars().count() <= MAX_ATTACHMENT_BYTES);
    }
}
