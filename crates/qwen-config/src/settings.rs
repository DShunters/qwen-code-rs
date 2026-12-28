//! Settings data model compatible with the subset of Qwen Code settings used by
//! the Rust port. Unknown fields are ignored for forward compatibility.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const fn default_true() -> bool {
    true
}

const fn default_shell_timeout() -> u64 {
    300
}

const fn default_max_attempts() -> u32 {
    3
}

/// Root settings object.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Model settings.
    pub model: ModelSettings,
    /// Custom providers.
    pub providers: BTreeMap<String, ProviderSettings>,
    /// Permissions and trusted directories.
    pub permissions: PermissionsSettings,
    /// Security switches.
    pub security: SecuritySettings,
    /// Tool settings.
    pub tools: ToolsSettings,
    /// Skills settings.
    pub skills: SkillsSettings,
    /// Plugin settings.
    pub plugins: PluginsSettings,
    /// General settings.
    pub general: GeneralSettings,
    /// UI settings.
    pub ui: UiSettings,
    /// Output settings.
    pub output: OutputSettings,
    /// Context settings.
    pub context: ContextSettings,
    /// Privacy settings.
    pub privacy: PrivacySettings,
    /// MCP server configurations.
    pub mcp_servers: BTreeMap<String, McpServerSettings>,
    /// Hook definitions by event name.
    pub hooks: BTreeMap<String, Vec<HookGroupSettings>>,
    /// Disable all hooks.
    pub disable_all_hooks: bool,
}

/// Model settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSettings {
    /// Default model name.
    pub name: Option<String>,
    /// Deprecated reasoning effort setting.
    pub reasoning_effort: Option<String>,
    /// Context window override in tokens.
    pub context_window: Option<u32>,
}

/// Provider configuration.
#[derive(Clone, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderSettings {
    /// Provider type (`openai-compatible`, `alibaba`, ...).
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Wire protocol (`openai`, ...).
    pub protocol: Option<String>,
    /// Auth header style.
    pub auth_type: Option<String>,
    /// Base URL (must be provided for custom providers).
    pub base_url: Option<String>,
    /// Optional separate base URL for embeddings requests (defaults to `baseUrl`).
    pub embeddings_base_url: Option<String>,
    /// Default model used for embeddings requests.
    pub embeddings_model: Option<String>,
    /// Optional separate API key for the embeddings endpoint (defaults to the provider key).
    pub embeddings_api_key: Option<String>,
    /// Optional inline API key. Prefer env vars or `qwen auth set-key`.
    pub api_key: Option<String>,
    /// Display name.
    pub display_name: Option<String>,
    /// Default model for this provider.
    pub model: Option<String>,
    /// Model entries (strings or objects with `id`/`name`).
    pub models: Vec<serde_json::Value>,
    /// First-payload timeout in milliseconds.
    pub first_payload_timeout_ms: Option<u64>,
    /// Stream idle timeout in milliseconds.
    pub stream_idle_timeout_ms: Option<u64>,
    /// Explicitly allow private/loopback endpoints for this provider.
    pub allow_private_endpoints: Option<bool>,
    /// Explicitly allow plain HTTP for localhost/dev endpoints.
    pub allow_insecure_localhost: Option<bool>,
}

impl fmt::Debug for ProviderSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderSettings")
            .field("kind", &self.kind)
            .field("protocol", &self.protocol)
            .field("auth_type", &self.auth_type)
            .field("base_url", &self.base_url)
            .field("embeddings_base_url", &self.embeddings_base_url)
            .field("embeddings_model", &self.embeddings_model)
            .field(
                "embeddings_api_key",
                &self.embeddings_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("display_name", &self.display_name)
            .field("model", &self.model)
            .field("models", &self.models)
            .field("first_payload_timeout_ms", &self.first_payload_timeout_ms)
            .field("stream_idle_timeout_ms", &self.stream_idle_timeout_ms)
            .field("allow_private_endpoints", &self.allow_private_endpoints)
            .field("allow_insecure_localhost", &self.allow_insecure_localhost)
            .finish()
    }
}

/// Permission-related settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct PermissionsSettings {
    /// Additional trusted workspace directories.
    pub additional_directories: Vec<String>,
    /// User-level trusted project directories.
    pub trust_directories: Vec<String>,
}

/// Security settings.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct SecuritySettings {
    /// Disable bypass-permissions mode even when requested by flag.
    pub disable_yolo_mode: bool,
    /// Enable environment variable redaction in logs.
    #[serde(default = "default_true")]
    pub environment_variable_redaction: bool,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self {
            disable_yolo_mode: false,
            environment_variable_redaction: true,
        }
    }
}

/// Shell tool settings.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ShellToolSettings {
    /// Inactivity timeout in seconds.
    #[serde(default = "default_shell_timeout")]
    pub inactivity_timeout: u64,
    /// Maximum captured output bytes.
    pub max_output_bytes: Option<usize>,
}

impl Default for ShellToolSettings {
    fn default() -> Self {
        Self {
            inactivity_timeout: default_shell_timeout(),
            max_output_bytes: None,
        }
    }
}

/// Tool settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolsSettings {
    /// Allowlist of core tool names.
    pub core: Option<Vec<String>>,
    /// Tool names to exclude.
    pub exclude: Vec<String>,
    /// Shell tool settings.
    pub shell: ShellToolSettings,
    /// Truncate tool outputs longer than this many bytes.
    pub truncate_tool_output_threshold: Option<usize>,
}

/// Skills settings.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillsSettings {
    /// Whether skills are enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Load compatibility `.agents/skills` directories.
    pub load_from_agents_directory: bool,
    /// Disabled skill names.
    pub disabled: Vec<String>,
    /// Disable scripts in skills.
    pub disable_shell_execution: bool,
}

impl Default for SkillsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            load_from_agents_directory: false,
            disabled: Vec::new(),
            disable_shell_execution: false,
        }
    }
}

/// Plugin settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginsSettings {
    /// Enabled plugin names.
    pub enabled: Vec<String>,
    /// Disabled plugin names.
    pub disabled: Vec<String>,
    /// Auto-update flag (not acted on by the Rust port).
    pub auto_update: Option<bool>,
}

/// General settings.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneralSettings {
    /// Default permission mode.
    pub default_permission_mode: Option<String>,
    /// Maximum retry attempts for fetch errors.
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    /// Retry fetch errors.
    pub retry_fetch_errors: bool,
    /// Enable auto update notifications (informational only).
    pub enable_auto_update_notification: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            default_permission_mode: None,
            max_attempts: default_max_attempts(),
            retry_fetch_errors: false,
            enable_auto_update_notification: false,
        }
    }
}

/// UI settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct UiSettings {
    /// Theme name.
    pub theme: Option<String>,
    /// Language code.
    pub language: Option<String>,
    /// Hide the startup banner.
    pub hide_banner: bool,
    /// Maximum agent turns per query.
    pub max_turns: Option<u32>,
}

/// Output settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputSettings {
    /// Default output format (`text`, `json`, `stream-json`).
    pub format: Option<String>,
}

/// Context settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextSettings {
    /// Context file name (`QWEN.md`).
    pub file_name: Option<String>,
    /// Discovery depth limit for context files.
    pub discovery_max_dirs: Option<usize>,
}

/// Privacy settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct PrivacySettings {
    /// Whether usage statistics are enabled (telemetry remains opt-in).
    pub usage_statistics_enabled: Option<bool>,
}

/// MCP server configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct McpServerSettings {
    /// Executable for stdio transport.
    pub command: Option<String>,
    /// Arguments for stdio transport.
    pub args: Vec<String>,
    /// Environment variables.
    pub env: BTreeMap<String, String>,
    /// Working directory.
    pub cwd: Option<String>,
    /// URL for remote transports.
    pub url: Option<String>,
    /// Transport type (`stdio`, `sse`, ...).
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Extra HTTP headers.
    pub headers: BTreeMap<String, String>,
    /// Timeout in seconds.
    pub timeout: Option<u64>,
    /// Trust requirement.
    pub trust: Option<String>,
    /// Disabled flag.
    pub disabled: bool,
    /// Tool names automatically allowed (still audited).
    pub always_allow: Vec<String>,
    /// Included tools filter.
    pub include_tools: Vec<String>,
    /// Excluded tools filter.
    pub exclude_tools: Vec<String>,
}

/// Hook matcher group.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct HookGroupSettings {
    /// Matcher pattern (exact, `*`, or simple `*` wildcards).
    pub matcher: Option<String>,
    /// Hook actions.
    pub hooks: Vec<HookActionSettings>,
}

/// One hook action.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct HookActionSettings {
    /// Hook name.
    pub name: Option<String>,
    /// Hook type (`command` supported; others fail closed with diagnostics).
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Shell command for command hooks.
    pub command: Option<String>,
    /// Timeout in seconds.
    pub timeout: Option<u64>,
}
