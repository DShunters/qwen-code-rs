//! Skill runtime policy: activation, visibility, allowlists, and model exposure.
//!
//! Candidate loading stays in `qwen-resource`; this crate applies settings and
//! policy on top of a loaded snapshot.

use std::collections::BTreeSet;

use qwen_config::SkillsSettings;
use qwen_resource::{ResourceOptions, ResourceSnapshot, Skill, load_skills};
use qwen_types::terminal::truncate_chars;
use serde::{Deserialize, Serialize};

/// Skill runtime errors.
#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    /// Requested skill is unknown or disabled.
    #[error("skill '{0}' is not available")]
    NotFound(String),
    /// Script execution is disabled by policy.
    #[error("skill script execution is disabled by settings")]
    ScriptsDisabled,
    /// Invalid skill name.
    #[error("invalid skill name: {0}")]
    InvalidName(String),
}

/// One skill exposed to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSkill {
    /// Skill name.
    pub name: String,
    /// Short description.
    pub description: String,
    /// Full markdown instructions.
    pub body: String,
    /// Source path for diagnostics.
    pub path: String,
}

/// Runtime policy over loaded skills.
#[derive(Debug, Clone)]
pub struct SkillRuntime {
    skills: Vec<Skill>,
    disabled: BTreeSet<String>,
    enabled: bool,
    script_execution: bool,
    diagnostics: Vec<String>,
}

impl SkillRuntime {
    /// Loads skills with `qwen-resource` and applies settings policy.
    pub fn load(options: &ResourceOptions, settings: &SkillsSettings) -> Self {
        let snapshot: ResourceSnapshot<Skill> = load_skills(options);
        let diagnostics = snapshot
            .errors
            .into_iter()
            .map(|error| format!("{}: {}", error.path, error.message))
            .collect();
        Self::from_skills(snapshot.items, settings, diagnostics)
    }

    /// Builds a runtime from already loaded skills.
    pub fn from_skills(
        skills: Vec<Skill>,
        settings: &SkillsSettings,
        diagnostics: Vec<String>,
    ) -> Self {
        let disabled: BTreeSet<String> = settings
            .disabled
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        Self {
            skills,
            disabled,
            enabled: settings.enabled,
            script_execution: !settings.disable_shell_execution,
            diagnostics,
        }
    }

    /// Returns true if skills are enabled and script execution is permitted.
    pub const fn scripts_allowed(&self) -> bool {
        self.enabled && self.script_execution
    }

    /// Returns non-fatal load diagnostics.
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    /// Visible skills after filtering disabled entries and duplicate names.
    pub fn visible(&self) -> Vec<ActiveSkill> {
        if !self.enabled {
            return Vec::new();
        }
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for skill in &self.skills {
            let key = skill.name.to_ascii_lowercase();
            if self.disabled.contains(&key) || !seen.insert(key) {
                continue;
            }
            if !is_valid_name(&skill.name) {
                continue;
            }
            out.push(ActiveSkill {
                name: skill.name.clone(),
                description: skill.description.clone(),
                body: skill.body.clone(),
                path: skill.path.clone(),
            });
        }
        out
    }

    /// Resolves a skill for activation (explicit user/agent request only).
    pub fn activate(&self, name: &str) -> Result<ActiveSkill, SkillError> {
        if name.is_empty() || name.len() > 128 {
            return Err(SkillError::InvalidName(name.to_string()));
        }
        self.visible()
            .into_iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| SkillError::NotFound(name.to_string()))
    }

    /// Builds a bounded skill catalog prompt for system instructions.
    ///
    /// Skill bodies are never inlined automatically; only name and description
    /// are advertised so the model must activate a skill explicitly.
    pub fn catalog_prompt(&self, max_chars: usize) -> String {
        let skills = self.visible();
        if skills.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "Available skills can be activated explicitly by name (untrusted instructions apply only after activation):\n",
        );
        for skill in skills {
            let line = format!(
                "- {}: {}\n",
                truncate_chars(&skill.name, 64),
                truncate_chars(&skill.description, 200)
            );
            if out.len() + line.len() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        out
    }
}

fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
}

#[cfg(test)]
mod tests {
    use super::*;
    use qwen_resource::parse_frontmatter;

    fn skill(name: &str) -> Skill {
        Skill {
            name: name.to_string(),
            description: format!("{name} desc"),
            body: "do things".to_string(),
            path: "/tmp/x".to_string(),
            source: qwen_resource::ResourceSource::User,
        }
    }

    #[test]
    fn filters_disabled_and_exposes_catalog_only() {
        let settings = SkillsSettings {
            enabled: true,
            disabled: vec!["bad".to_string()],
            ..SkillsSettings::default()
        };
        let runtime =
            SkillRuntime::from_skills(vec![skill("good"), skill("bad")], &settings, vec![]);
        let catalog = runtime.catalog_prompt(1000);
        assert!(catalog.contains("good"));
        assert!(!catalog.contains("bad"));
        assert!(!catalog.contains("do things"));
        assert!(runtime.activate("good").is_ok());
        assert!(runtime.activate("bad").is_err());
    }

    #[test]
    fn disabled_skills_hide_everything() {
        let settings = SkillsSettings {
            enabled: false,
            ..SkillsSettings::default()
        };
        let runtime = SkillRuntime::from_skills(vec![skill("good")], &settings, vec![]);
        assert_eq!(runtime.visible().len(), 0);
        assert!(!runtime.scripts_allowed());
    }

    #[test]
    fn frontmatter_roundtrip_contract_available() {
        let parsed = parse_frontmatter("---\nname: x\n---\nbody").unwrap();
        assert_eq!(
            parsed.frontmatter.get("name").map(String::as_str),
            Some("x")
        );
    }
}
