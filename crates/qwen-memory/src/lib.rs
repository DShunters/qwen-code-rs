//! Persistent user/project memory entries with secret redaction.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use qwen_types::paths::{ensure_private_dir, write_private_file_atomic};
use qwen_types::redact_secrets;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// Maximum bytes per memory entry.
pub const MAX_MEMORY_ENTRY_BYTES: usize = 8 * 1024;
/// Maximum entries per scope.
pub const MAX_MEMORY_ENTRIES: usize = 5000;

/// Memory errors.
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    /// I/O failure.
    #[error("memory I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// Invalid input or corrupt store.
    #[error("invalid memory store {path}: {reason}")]
    Invalid {
        /// Path involved.
        path: PathBuf,
        /// Reason.
        reason: String,
    },
}

/// One stored memory entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    /// Entry id.
    pub id: String,
    /// Memory text (redacted before storage).
    pub text: String,
    /// Tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Scope (`user` or `project`).
    pub scope: String,
    /// Creation timestamp.
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Store combining user and project memory files.
#[derive(Debug, Clone)]
pub struct MemoryStore {
    user_path: PathBuf,
    project_path: PathBuf,
    project_enabled: bool,
}

impl MemoryStore {
    /// Creates a store; project memory is disabled when the workspace is untrusted.
    pub fn new(config_dir: &Path, workspace: &Path, trusted: bool) -> Self {
        Self {
            user_path: config_dir.join("memory.json"),
            project_path: workspace.join(".qwen").join("memory.json"),
            project_enabled: trusted,
        }
    }

    /// Lists entries across enabled scopes.
    pub fn list(&self) -> Result<Vec<MemoryEntry>, MemoryError> {
        let mut entries = read_entries(&self.user_path, "user")?;
        if self.project_enabled {
            entries.extend(read_entries(&self.project_path, "project")?);
        }
        Ok(entries)
    }

    /// Adds a memory entry, redacting credential patterns.
    pub fn add(
        &self,
        scope: &str,
        text: &str,
        tags: Vec<String>,
    ) -> Result<MemoryEntry, MemoryError> {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_MEMORY_ENTRY_BYTES {
            return Err(MemoryError::Invalid {
                path: self.user_path.clone(),
                reason: format!("memory text must be 1-{MAX_MEMORY_ENTRY_BYTES} bytes"),
            });
        }
        let path = match scope {
            "user" => &self.user_path,
            "project" if self.project_enabled => &self.project_path,
            "project" => {
                return Err(MemoryError::Invalid {
                    path: self.project_path.clone(),
                    reason: "project memory requires a trusted workspace".to_string(),
                });
            }
            other => {
                return Err(MemoryError::Invalid {
                    path: self.user_path.clone(),
                    reason: format!("unknown memory scope '{other}'"),
                });
            }
        };
        let mut entries = read_entries(path, scope)?;
        if entries.len() >= MAX_MEMORY_ENTRIES {
            return Err(MemoryError::Invalid {
                path: path.clone(),
                reason: "memory store is full".to_string(),
            });
        }
        let entry = MemoryEntry {
            id: uuid::Uuid::new_v4().to_string(),
            text: redact_secrets(text),
            tags: tags.into_iter().map(|tag| redact_secrets(&tag)).collect(),
            scope: scope.to_string(),
            created_at: qwen_types::timestamp::now(),
        };
        entries.push(entry.clone());
        write_entries(path, &entries)?;
        Ok(entry)
    }

    /// Searches entries by case-insensitive substring.
    pub fn search(&self, query: &str) -> Result<Vec<MemoryEntry>, MemoryError> {
        let lower = query.to_lowercase();
        Ok(self
            .list()?
            .into_iter()
            .filter(|entry| {
                entry.text.to_lowercase().contains(&lower)
                    || entry
                        .tags
                        .iter()
                        .any(|tag| tag.to_lowercase().contains(&lower))
            })
            .collect())
    }

    /// Removes an entry by id across scopes.
    pub fn remove(&self, id: &str) -> Result<bool, MemoryError> {
        let mut removed = false;
        let mut user_entries = read_entries(&self.user_path, "user")?;
        let before = user_entries.len();
        user_entries.retain(|entry| entry.id != id);
        if user_entries.len() != before {
            write_entries(&self.user_path, &user_entries)?;
            removed = true;
        }
        if self.project_enabled {
            let mut project_entries = read_entries(&self.project_path, "project")?;
            let before = project_entries.len();
            project_entries.retain(|entry| entry.id != id);
            if project_entries.len() != before {
                write_entries(&self.project_path, &project_entries)?;
                removed = true;
            }
        }
        Ok(removed)
    }
}

fn read_entries(path: &Path, scope: &str) -> Result<Vec<MemoryEntry>, MemoryError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(MemoryError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    if metadata.file_type().is_symlink() || metadata.len() > 16 * 1024 * 1024 {
        return Err(MemoryError::Invalid {
            path: path.to_path_buf(),
            reason: "memory file is a symlink or too large".to_string(),
        });
    }
    let bytes = fs::read(path).map_err(|source| MemoryError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut entries: Vec<MemoryEntry> =
        serde_json::from_slice(&bytes).map_err(|error| MemoryError::Invalid {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
    for entry in &mut entries {
        entry.scope = scope.to_string();
    }
    Ok(entries)
}

fn write_entries(path: &Path, entries: &[MemoryEntry]) -> Result<(), MemoryError> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent).map_err(|source| MemoryError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let bytes = serde_json::to_vec_pretty(entries).map_err(|error| MemoryError::Invalid {
        path: path.to_path_buf(),
        reason: error.to_string(),
    })?;
    write_private_file_atomic(path, &bytes).map_err(|source| MemoryError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_search_remove_redacts_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        let store = MemoryStore::new(dir.path(), &workspace, true);
        let entry = store
            .add(
                "user",
                "remember api_key=sk-1234567890abcdef",
                vec!["cfg".to_string()],
            )
            .unwrap();
        assert!(!entry.text.contains("sk-1234567890abcdef"));
        assert_eq!(store.search("remember").unwrap().len(), 1);
        assert!(store.remove(&entry.id).unwrap());
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn project_memory_requires_trust() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        let store = MemoryStore::new(dir.path(), &workspace, false);
        assert!(store.add("project", "x", vec![]).is_err());
    }
}
