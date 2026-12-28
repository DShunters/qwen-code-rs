//! Session persistence under `<config_dir>/sessions/<project_id>/<session_id>.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use qwen_types::paths::{ensure_private_dir, write_private_file_atomic};
use qwen_types::{Message, SessionId, Usage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

/// Maximum session file size accepted on load (64 MiB).
pub const MAX_SESSION_BYTES: u64 = 64 * 1024 * 1024;

/// Session errors.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// Filesystem failure.
    #[error("session I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// Invalid session id/path or corrupt JSON.
    #[error("invalid session {0}: {1}")]
    Invalid(String, String),
}

/// A persisted conversation session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// Session identifier.
    pub id: SessionId,
    /// Optional display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Working directory.
    pub cwd: PathBuf,
    /// Model used.
    pub model: String,
    /// Creation time.
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Last update time.
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    /// Conversation messages (excluding system prompt).
    pub messages: Vec<Message>,
    /// Accumulated usage.
    #[serde(default)]
    pub usage: Usage,
}

impl Session {
    /// Creates a new session.
    pub fn new(cwd: PathBuf, model: impl Into<String>, name: Option<String>) -> Self {
        let now = qwen_types::timestamp::now();
        Self {
            id: SessionId::new(uuid::Uuid::new_v4().to_string()),
            name,
            cwd,
            model: model.into(),
            created_at: now,
            updated_at: now,
            messages: Vec::new(),
            usage: Usage::default(),
        }
    }
}

/// Computes a stable filesystem-safe project identifier for a working directory.
pub fn project_id(cwd: &Path) -> String {
    let canonical = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Filesystem-backed session store.
#[derive(Debug, Clone)]
pub struct SessionStore {
    config_dir: PathBuf,
}

impl SessionStore {
    /// Creates a store rooted at the user config directory.
    pub const fn new(config_dir: PathBuf) -> Self {
        Self { config_dir }
    }

    /// Directory holding sessions for a workspace.
    pub fn project_dir(&self, cwd: &Path) -> PathBuf {
        self.config_dir.join("sessions").join(project_id(cwd))
    }

    /// Saves a session atomically with private permissions.
    pub fn save(&self, session: &Session) -> Result<(), SessionError> {
        validate_session_id(session.id.as_str())?;
        let dir = self.project_dir(&session.cwd);
        ensure_private_dir(&dir).map_err(|source| SessionError::Io {
            path: dir.clone(),
            source,
        })?;
        let path = dir.join(format!("{}.json", session.id.as_str()));
        let bytes = serde_json::to_vec_pretty(session)
            .map_err(|error| SessionError::Invalid(session.id.to_string(), error.to_string()))?;
        write_private_file_atomic(&path, &bytes).map_err(|source| SessionError::Io { path, source })
    }

    /// Loads a session by id.
    pub fn load(&self, cwd: &Path, session_id: &str) -> Result<Session, SessionError> {
        validate_session_id(session_id)?;
        let path = self.project_dir(cwd).join(format!("{session_id}.json"));
        read_session_file(&path)
    }

    /// Lists sessions for a workspace, most recently updated first.
    pub fn list(&self, cwd: &Path) -> Result<Vec<Session>, SessionError> {
        let dir = self.project_dir(cwd);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(SessionError::Io { path: dir, source });
            }
        };
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if let Ok(session) = read_session_file(&path) {
                sessions.push(session);
            }
        }
        sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
        Ok(sessions)
    }

    /// Loads the most recent session for a workspace.
    pub fn latest(&self, cwd: &Path) -> Result<Option<Session>, SessionError> {
        Ok(self.list(cwd)?.into_iter().next())
    }

    /// Deletes a session by id.
    pub fn delete(&self, cwd: &Path, session_id: &str) -> Result<bool, SessionError> {
        validate_session_id(session_id)?;
        let path = self.project_dir(cwd).join(format!("{session_id}.json"));
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(SessionError::Io { path, source }),
        }
    }
}

fn validate_session_id(session_id: &str) -> Result<(), SessionError> {
    if session_id.is_empty()
        || session_id.len() > 128
        || !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(SessionError::Invalid(
            session_id.to_string(),
            "session id must be 1-128 chars of [A-Za-z0-9_-]".to_string(),
        ));
    }
    Ok(())
}

fn read_session_file(path: &Path) -> Result<Session, SessionError> {
    let metadata = fs::symlink_metadata(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(SessionError::Invalid(
            path.display().to_string(),
            "refusing symlinked session file".to_string(),
        ));
    }
    if metadata.len() > MAX_SESSION_BYTES {
        return Err(SessionError::Invalid(
            path.display().to_string(),
            "session file too large".to_string(),
        ));
    }
    let bytes = fs::read(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|error| SessionError::Invalid(path.display().to_string(), error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_list_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        let store = SessionStore::new(dir.path().join("config"));
        let mut session = Session::new(workspace.clone(), "model-x", Some("demo".to_string()));
        session.messages.push(Message::user("hello"));
        store.save(&session).unwrap();

        let loaded = store.load(&workspace, session.id.as_str()).unwrap();
        assert_eq!(loaded.messages, session.messages);
        assert_eq!(store.list(&workspace).unwrap().len(), 1);
        assert_eq!(store.latest(&workspace).unwrap().unwrap().id, session.id);
        assert!(store.delete(&workspace, session.id.as_str()).unwrap());
        assert!(store.list(&workspace).unwrap().is_empty());
    }

    #[test]
    fn rejects_path_traversal_session_id() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        let store = SessionStore::new(dir.path().join("config"));
        assert!(store.load(&workspace, "../../etc/passwd").is_err());
    }
}
