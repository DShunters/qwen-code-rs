//! Settings, provider resolution, trust policy, and settings storage.

pub mod provider;
pub mod service;
pub mod settings;

pub use provider::{ResolvedProvider, resolve_provider};
pub use service::{
    LoadedSettings, SettingsPaths, add_trusted_directory, is_workspace_trusted, load_settings,
    read_json_file, settings_paths, update_json_file,
};

/// Generates the JSON Schema for `Settings`.
pub fn settings_json_schema() -> Result<serde_json::Value, ConfigError> {
    let schema = schemars::schema_for!(Settings);
    serde_json::to_value(schema).map_err(|error| ConfigError::Schema(error.to_string()))
}
pub use settings::{
    ContextSettings, GeneralSettings, HookActionSettings, HookGroupSettings, McpServerSettings,
    ModelSettings, OutputSettings, PermissionsSettings, PluginsSettings, PrivacySettings,
    ProviderSettings, SecuritySettings, Settings, SkillsSettings, ToolsSettings, UiSettings,
};

use std::path::PathBuf;

/// Configuration errors.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Filesystem failure.
    #[error("config I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// Invalid JSON.
    #[error("invalid JSON in {path}: {source}")]
    Json {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: serde_json::Error,
    },
    /// Settings file exceeds the safety limit or has wrong shape.
    #[error("invalid settings file {path}: {reason}")]
    Invalid {
        /// Path involved.
        path: PathBuf,
        /// Reason.
        reason: String,
    },
    /// Provider/model selection failed.
    #[error("provider configuration error: {0}")]
    Provider(String),
    /// Schema generation failed.
    #[error("schema error: {0}")]
    Schema(String),
}
