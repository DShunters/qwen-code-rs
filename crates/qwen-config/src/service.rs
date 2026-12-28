//! Settings file loading, deep merging, trust checks, and atomic updates.

use std::fs;
use std::path::{Path, PathBuf};

use qwen_types::paths::{config_dir, project_config_dir, write_private_file_atomic};
use serde_json::Value;

use crate::{ConfigError, Settings};

/// Maximum settings file size (2 MiB).
const MAX_SETTINGS_BYTES: u64 = 2 * 1024 * 1024;

/// Resolved settings file locations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPaths {
    /// User settings.
    pub user_settings: PathBuf,
    /// Project settings (loaded only when trusted).
    pub project_settings: PathBuf,
    /// Project local settings (loaded only when trusted).
    pub project_local_settings: PathBuf,
    /// User config root.
    pub config_dir: PathBuf,
    /// Project config root.
    pub project_config_dir: PathBuf,
}

/// Computes settings paths for a workspace and optional config-dir override.
pub fn settings_paths(workspace: &Path, config_dir_override: Option<&Path>) -> SettingsPaths {
    let user_dir = config_dir_override.map_or_else(config_dir, Path::to_path_buf);
    let project_dir = project_config_dir(workspace);
    SettingsPaths {
        user_settings: user_dir.join("settings.json"),
        project_settings: project_dir.join("settings.json"),
        project_local_settings: project_dir.join("settings.local.json"),
        config_dir: user_dir,
        project_config_dir: project_dir,
    }
}

/// Result of loading and merging settings.
#[derive(Debug, Clone)]
pub struct LoadedSettings {
    /// Effective merged settings.
    pub settings: Settings,
    /// Whether the workspace is trusted.
    pub trusted: bool,
    /// Files that were successfully loaded.
    pub sources: Vec<PathBuf>,
    /// Non-fatal warnings (e.g. ignored untrusted project settings).
    pub warnings: Vec<String>,
    /// Resolved paths.
    pub paths: SettingsPaths,
}

/// Loads and merges user, project, and local settings.
///
/// Project and local settings are only applied when the workspace is trusted
/// (explicit `trusted` flag or user-level `permissions.trustDirectories`).
pub fn load_settings(
    workspace: &Path,
    config_dir_override: Option<&Path>,
    trusted_flag: bool,
) -> Result<LoadedSettings, ConfigError> {
    let paths = settings_paths(workspace, config_dir_override);
    let mut merged = Value::Object(serde_json::Map::new());
    let mut sources = Vec::new();
    let mut warnings = Vec::new();

    if let Some(user) = read_json_file(&paths.user_settings)? {
        deep_merge(&mut merged, &user);
        sources.push(paths.user_settings.clone());
    }

    let mut trusted = trusted_flag;
    if !trusted {
        let user_settings: Settings = serde_json::from_value(merged.clone()).unwrap_or_default();
        trusted = is_workspace_trusted(&user_settings, workspace);
    }
    if trusted {
        if let Some(project) = read_json_file(&paths.project_settings)? {
            deep_merge(&mut merged, &project);
            sources.push(paths.project_settings.clone());
        }
        if let Some(local) = read_json_file(&paths.project_local_settings)? {
            deep_merge(&mut merged, &local);
            sources.push(paths.project_local_settings.clone());
        }
    } else if paths.project_settings.exists() {
        warnings.push(format!(
            "ignoring untrusted project settings: {}",
            paths.project_settings.display()
        ));
    }

    let settings: Settings =
        serde_json::from_value(merged).map_err(|error| ConfigError::Invalid {
            path: paths.user_settings.clone(),
            reason: format!("settings shape mismatch: {error}"),
        })?;

    Ok(LoadedSettings {
        settings,
        trusted,
        sources,
        warnings,
        paths,
    })
}

/// Reads a JSON object from an existing file, rejecting symlinks and huge files.
pub fn read_json_file(path: &Path) -> Result<Option<Value>, ConfigError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    if metadata.file_type().is_symlink() {
        return Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            reason: "refusing to read symlinked settings file".to_string(),
        });
    }
    if metadata.len() > MAX_SETTINGS_BYTES {
        return Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            reason: format!("settings file exceeds {MAX_SETTINGS_BYTES} bytes"),
        });
    }
    let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|source| ConfigError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    if !value.is_object() {
        return Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            reason: "settings root must be a JSON object".to_string(),
        });
    }
    Ok(Some(value))
}

fn deep_merge(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (key, overlay_value) in overlay_map {
                match base_map.get_mut(key) {
                    Some(base_value) => deep_merge(base_value, overlay_value),
                    None => {
                        base_map.insert(key.clone(), overlay_value.clone());
                    }
                }
            }
        }
        (base_value, overlay_value) => *base_value = overlay_value.clone(),
    }
}

/// Checks user-level trusted directories against a workspace path.
pub fn is_workspace_trusted(settings: &Settings, workspace: &Path) -> bool {
    let workspace_canonical =
        fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    settings.permissions.trust_directories.iter().any(|entry| {
        let candidate = qwen_types::paths::expand_tilde(entry);
        let candidate = fs::canonicalize(&candidate).unwrap_or(candidate);
        candidate == workspace_canonical
    })
}

/// Atomically updates a JSON settings file while preserving unknown fields.
pub fn update_json_file<F>(path: &Path, mut mutate: F) -> Result<(), ConfigError>
where
    F: FnMut(&mut serde_json::Map<String, Value>),
{
    let mut value = read_json_file(path)?.unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let object = value.as_object_mut().ok_or_else(|| ConfigError::Invalid {
        path: path.to_path_buf(),
        reason: "settings root must be a JSON object".to_string(),
    })?;
    mutate(object);
    let bytes = serde_json::to_vec_pretty(&value).map_err(|source| ConfigError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    write_private_file_atomic(path, &bytes).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Adds a directory to user-level trusted directories.
pub fn add_trusted_directory(config_dir: &Path, directory: &Path) -> Result<PathBuf, ConfigError> {
    let canonical = fs::canonicalize(directory).map_err(|source| ConfigError::Io {
        path: directory.to_path_buf(),
        source,
    })?;
    let user_settings = config_dir.join("settings.json");
    let value = canonical.to_string_lossy().into_owned();
    update_json_file(&user_settings, |root| {
        let permissions = root
            .entry("permissions".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !permissions.is_object() {
            *permissions = Value::Object(serde_json::Map::new());
        }
        if let Some(map) = permissions.as_object_mut() {
            let entries = map
                .entry("trustDirectories".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if !entries.is_array() {
                *entries = Value::Array(Vec::new());
            }
            if let Some(array) = entries.as_array_mut()
                && !array
                    .iter()
                    .any(|item| item.as_str() == Some(value.as_str()))
            {
                array.push(Value::String(value.clone()));
            }
        }
    })?;
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_respects_trust() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let config = dir.path().join("config");
        fs::create_dir_all(workspace.join(".qwen")).unwrap();
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("settings.json"),
            r#"{"model":{"name":"user-model"},"permissions":{"trustDirectories":[]}}"#,
        )
        .unwrap();
        fs::write(
            workspace.join(".qwen/settings.json"),
            r#"{"model":{"name":"project-model"}}"#,
        )
        .unwrap();

        let loaded = load_settings(&workspace, Some(&config), false).unwrap();
        assert_eq!(loaded.settings.model.name.as_deref(), Some("user-model"));
        assert!(!loaded.trusted);
        assert_eq!(loaded.warnings.len(), 1);

        add_trusted_directory(&config, &workspace).unwrap();
        let loaded = load_settings(&workspace, Some(&config), false).unwrap();
        assert!(loaded.trusted);
        assert_eq!(loaded.settings.model.name.as_deref(), Some("project-model"));
    }

    #[test]
    fn local_settings_override_project() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let config = dir.path().join("config");
        fs::create_dir_all(workspace.join(".qwen")).unwrap();
        fs::create_dir_all(&config).unwrap();
        fs::write(
            workspace.join(".qwen/settings.json"),
            r#"{"ui":{"theme":"dark"},"tools":{"shell":{"inactivityTimeout":10}}}"#,
        )
        .unwrap();
        fs::write(
            workspace.join(".qwen/settings.local.json"),
            r#"{"ui":{"theme":"light"}}"#,
        )
        .unwrap();
        let loaded = load_settings(&workspace, Some(&config), true).unwrap();
        assert_eq!(loaded.settings.ui.theme.as_deref(), Some("light"));
        assert_eq!(loaded.settings.tools.shell.inactivity_timeout, 10);
    }

    #[test]
    fn rejects_symlinked_settings() {
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("config");
            fs::create_dir_all(&config).unwrap();
            let real = dir.path().join("real.json");
            fs::write(&real, r#"{"model":{"name":"x"}}"#).unwrap();
            std::os::unix::fs::symlink(&real, config.join("settings.json")).unwrap();
            let workspace = dir.path().join("workspace");
            fs::create_dir_all(&workspace).unwrap();
            assert!(load_settings(&workspace, Some(&config), false).is_err());
        }
    }
}
