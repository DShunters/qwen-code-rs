//! Plugin manifests, discovery, validation, activation, and trust boundaries.
//!
//! Plugins are declarative in this build: manifests are validated, but plugin
//! code is never executed automatically. Unsupported manifest capabilities are
//! reported fail-closed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use qwen_config::PluginsSettings;
use qwen_types::terminal::truncate_chars;
use serde::{Deserialize, Serialize};

/// Maximum plugin manifest bytes.
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
/// Maximum manifest entries per directory.
pub const MAX_DISCOVERED_PLUGINS: usize = 256;

/// Plugin errors.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// Manifest parse or validation error.
    #[error("invalid plugin manifest {path}: {reason}")]
    Invalid {
        /// Manifest path.
        path: PathBuf,
        /// Reason.
        reason: String,
    },
    /// I/O failure.
    #[error("plugin I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
}

/// Validated plugin manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// Plugin name.
    pub name: String,
    /// Semantic version string.
    #[serde(default)]
    pub version: String,
    /// Description.
    #[serde(default)]
    pub description: String,
    /// Optional commands directory (relative).
    #[serde(default)]
    pub commands: Option<String>,
    /// Optional skills directory (relative).
    #[serde(default)]
    pub skills: Option<String>,
    /// Optional agents directory (relative).
    #[serde(default)]
    pub agents: Option<String>,
}

/// A discovered plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plugin {
    /// Validated manifest.
    pub manifest: PluginManifest,
    /// Plugin root directory (canonicalized).
    pub root: PathBuf,
    /// Source scope.
    pub scope: String,
    /// Whether the plugin is enabled.
    pub enabled: bool,
}

/// Snapshot of discovered plugins with diagnostics.
#[derive(Debug, Clone, Default)]
pub struct PluginSnapshot {
    /// Discovered plugins.
    pub plugins: Vec<Plugin>,
    /// Diagnostics for rejected or skipped entries.
    pub diagnostics: Vec<String>,
}

/// Discovers plugins from user config and (only if trusted) project scope.
pub fn discover_plugins(
    config_dir: &Path,
    workspace: &Path,
    trusted: bool,
    settings: &PluginsSettings,
) -> PluginSnapshot {
    let mut snapshot = PluginSnapshot::default();
    let mut roots: Vec<(PathBuf, &str)> = vec![(config_dir.join("plugins"), "user")];
    if trusted {
        roots.push((workspace.join(".qwen").join("plugins"), "project"));
    }
    let enabled: Vec<&str> = settings.enabled.iter().map(String::as_str).collect();
    let disabled: Vec<&str> = settings.disabled.iter().map(String::as_str).collect();
    for (root, scope) in roots {
        let entries = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                snapshot
                    .diagnostics
                    .push(format!("cannot read {}: {error}", root.display()));
                continue;
            }
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .take(MAX_DISCOVERED_PLUGINS)
            .collect();
        paths.sort();
        for dir in paths {
            let Ok(metadata) = fs::symlink_metadata(&dir) else {
                continue;
            };
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                snapshot.diagnostics.push(format!(
                    "skipping non-directory/symlink plugin path {}",
                    dir.display()
                ));
                continue;
            }
            match load_plugin(&dir, scope) {
                Ok(mut plugin) => {
                    let name = plugin.manifest.name.as_str();
                    let is_enabled = if disabled.contains(&name) {
                        false
                    } else if enabled.is_empty() {
                        true
                    } else {
                        enabled.contains(&name)
                    };
                    plugin.enabled = is_enabled;
                    snapshot.plugins.push(plugin);
                }
                Err(error) => snapshot.diagnostics.push(error.to_string()),
            }
        }
    }
    snapshot
}

fn load_plugin(dir: &Path, scope: &str) -> Result<Plugin, PluginError> {
    let manifest_path = dir.join("plugin.json");
    let metadata = fs::symlink_metadata(&manifest_path).map_err(|source| PluginError::Io {
        path: manifest_path.clone(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(PluginError::Invalid {
            path: manifest_path,
            reason: "refusing symlinked manifest".to_string(),
        });
    }
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(PluginError::Invalid {
            path: manifest_path,
            reason: "manifest exceeds size limit".to_string(),
        });
    }
    let text = fs::read_to_string(&manifest_path).map_err(|source| PluginError::Io {
        path: manifest_path.clone(),
        source,
    })?;
    let manifest: PluginManifest =
        serde_json::from_str(&text).map_err(|error| PluginError::Invalid {
            path: manifest_path.clone(),
            reason: error.to_string(),
        })?;
    validate_manifest(&manifest, &manifest_path)?;
    let root = fs::canonicalize(dir).map_err(|source| PluginError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for relative in [&manifest.commands, &manifest.skills, &manifest.agents]
        .into_iter()
        .flatten()
    {
        validate_relative_subdir(&root, relative, &manifest_path)?;
    }
    Ok(Plugin {
        manifest,
        root,
        scope: scope.to_string(),
        enabled: false,
    })
}

fn validate_manifest(manifest: &PluginManifest, path: &Path) -> Result<(), PluginError> {
    if manifest.name.is_empty()
        || manifest.name.len() > 128
        || !manifest
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(PluginError::Invalid {
            path: path.to_path_buf(),
            reason: "plugin name must be 1-128 chars of [A-Za-z0-9._-]".to_string(),
        });
    }
    Ok(())
}

fn validate_relative_subdir(
    root: &Path,
    relative: &str,
    manifest_path: &Path,
) -> Result<(), PluginError> {
    let candidate = Path::new(relative);
    if candidate.is_absolute()
        || candidate
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(PluginError::Invalid {
            path: manifest_path.to_path_buf(),
            reason: format!("plugin subdirectory '{relative}' must be relative without '..'"),
        });
    }
    let full = root.join(candidate);
    match fs::canonicalize(&full) {
        Ok(canonical) if canonical.starts_with(root) => Ok(()),
        Ok(_) => Err(PluginError::Invalid {
            path: manifest_path.to_path_buf(),
            reason: format!("plugin subdirectory '{relative}' escapes the plugin root"),
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PluginError::Io {
            path: full,
            source: error,
        }),
    }
}

/// Renders a bounded informational listing of plugins.
pub fn render_plugin_list(snapshot: &PluginSnapshot) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    if snapshot.plugins.is_empty() {
        out.push_str("No plugins installed.\n");
    }
    for plugin in &snapshot.plugins {
        let status = if plugin.enabled {
            "enabled"
        } else {
            "disabled"
        };
        let _ = writeln!(
            out,
            "{} {} ({}, {}) - {}",
            truncate_chars(&plugin.manifest.name, 64),
            truncate_chars(&plugin.manifest.version, 32),
            status,
            plugin.scope,
            truncate_chars(&plugin.manifest.description, 200),
        );
    }
    for diagnostic in &snapshot.diagnostics {
        let _ = writeln!(out, "warning: {}", truncate_chars(diagnostic, 500));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_and_validates_manifests_with_trust() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("proj");
        let config = dir.path().join("config");
        fs::create_dir_all(workspace.join(".qwen/plugins/proj-plugin")).unwrap();
        fs::create_dir_all(config.join("plugins/user-plugin")).unwrap();
        fs::write(
            workspace.join(".qwen/plugins/proj-plugin/plugin.json"),
            r#"{"name":"proj-plugin","version":"1.0.0"}"#,
        )
        .unwrap();
        fs::write(
            config.join("plugins/user-plugin/plugin.json"),
            r#"{"name":"user-plugin","version":"0.1.0"}"#,
        )
        .unwrap();
        fs::create_dir_all(config.join("plugins/evil")).unwrap();
        fs::write(
            config.join("plugins/evil/plugin.json"),
            r#"{"name":"evil","commands":"../../etc"}"#,
        )
        .unwrap();

        let settings = PluginsSettings::default();
        let untrusted = discover_plugins(&config, &workspace, false, &settings);
        assert_eq!(untrusted.plugins.len(), 1);
        assert_eq!(untrusted.plugins[0].manifest.name, "user-plugin");
        assert!(
            untrusted
                .diagnostics
                .iter()
                .any(|d| d.contains("..") || d.contains("escapes"))
        );

        let trusted = discover_plugins(&config, &workspace, true, &settings);
        assert_eq!(trusted.plugins.len(), 2);
    }
}
