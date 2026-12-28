//! Credential storage and API-key resolution.
//!
//! Secrets are kept in `SecretString` values, written atomically with `0600`
//! permissions, and never logged or serialized through `Debug`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use qwen_types::paths::write_private_file_atomic;
use qwen_types::secrets::SecretString;
use serde_json::Value;

/// Auth errors.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// Filesystem error.
    #[error("auth storage I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// Invalid auth file.
    #[error("invalid auth storage {path}: {reason}")]
    Invalid {
        /// Path involved.
        path: PathBuf,
        /// Reason.
        reason: String,
    },
    /// Missing credential.
    #[error(
        "no API key found for provider '{provider}': set it via auth file, settings, or one of {env_vars:?}"
    )]
    Missing {
        /// Provider id.
        provider: String,
        /// Environment variable names checked.
        env_vars: Vec<String>,
    },
    /// Could not acquire the auth store lock.
    #[error("timed out waiting for auth store lock {0}")]
    LockTimeout(PathBuf),
}

/// In-memory credential store.
pub struct AuthStore {
    path: PathBuf,
    keys: BTreeMap<String, SecretString>,
}

impl fmt::Debug for AuthStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthStore")
            .field("path", &self.path)
            .field("providers", &self.keys.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl AuthStore {
    /// Loads the auth store from `<config_dir>/auth.json`.
    pub fn load(config_dir: &Path) -> Result<Self, AuthError> {
        let path = config_dir.join("auth.json");
        let keys = read_store(&path)?;
        Ok(Self { path, keys })
    }

    /// Returns the stored key for a provider.
    pub fn get(&self, provider_id: &str) -> Option<&SecretString> {
        self.keys.get(provider_id)
    }

    /// Stores or replaces the key for a provider and persists atomically.
    pub fn set(&mut self, provider_id: &str, key: SecretString) -> Result<(), AuthError> {
        validate_provider_id(provider_id).map_err(|reason| AuthError::Invalid {
            path: self.path.clone(),
            reason,
        })?;
        let mut next = self.keys.clone();
        next.insert(provider_id.to_string(), key);
        self.persist(&next)?;
        self.keys = next;
        Ok(())
    }

    /// Removes the key for a provider and persists atomically.
    pub fn remove(&mut self, provider_id: &str) -> Result<bool, AuthError> {
        let Some(remaining) = self.keys.get(provider_id).map(|_| {
            let mut next = self.keys.clone();
            next.remove(provider_id);
            next
        }) else {
            return Ok(false);
        };
        self.persist(&remaining)?;
        self.keys = remaining;
        Ok(true)
    }

    /// Lists provider ids without exposing secrets.
    pub fn providers(&self) -> Vec<&str> {
        self.keys.keys().map(String::as_str).collect()
    }

    fn persist(&self, keys: &BTreeMap<String, SecretString>) -> Result<(), AuthError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        let _lock = FileLock::acquire(&parent.join(".auth.lock"))?;
        let mut object = serde_json::Map::new();
        for (provider, key) in keys {
            object.insert(
                provider.clone(),
                serde_json::json!({ "apiKey": key.expose_secret() }),
            );
        }
        let bytes = serde_json::to_vec_pretty(&Value::Object(object)).map_err(|error| {
            AuthError::Invalid {
                path: self.path.clone(),
                reason: format!("failed to serialize auth store: {error}"),
            }
        })?;
        write_private_file_atomic(&self.path, &bytes).map_err(|source| AuthError::Io {
            path: self.path.clone(),
            source,
        })
    }
}

use qwen_types::secrets::ExposeSecret;

fn validate_provider_id(provider_id: &str) -> Result<(), String> {
    if provider_id.is_empty()
        || provider_id.len() > 128
        || !provider_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("provider id must be 1-128 chars of [A-Za-z0-9._-]".to_string());
    }
    Ok(())
}

/// Loads the auth file and returns all stored secrets.
pub fn load_auth_file(config_dir: &Path) -> Result<AuthStore, AuthError> {
    AuthStore::load(config_dir)
}

fn read_store(path: &Path) -> Result<BTreeMap<String, SecretString>, AuthError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(source) => {
            return Err(AuthError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    if metadata.file_type().is_symlink() {
        return Err(AuthError::Invalid {
            path: path.to_path_buf(),
            reason: "refusing to read symlinked auth file".to_string(),
        });
    }
    if metadata.len() > 1_048_576 {
        return Err(AuthError::Invalid {
            path: path.to_path_buf(),
            reason: "auth file exceeds size limit".to_string(),
        });
    }
    let text = fs::read_to_string(path).map_err(|source| AuthError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|error| AuthError::Invalid {
        path: path.to_path_buf(),
        reason: format!("invalid JSON: {error}"),
    })?;
    let Some(object) = value.as_object() else {
        return Err(AuthError::Invalid {
            path: path.to_path_buf(),
            reason: "auth file root must be an object".to_string(),
        });
    };
    let mut keys = BTreeMap::new();
    for (provider, entry) in object {
        if let Err(reason) = validate_provider_id(provider) {
            return Err(AuthError::Invalid {
                path: path.to_path_buf(),
                reason,
            });
        }
        let secret = match entry {
            Value::String(text) => Some(text.clone()),
            Value::Object(map) => map
                .get("apiKey")
                .or_else(|| map.get("api_key"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            _ => None,
        };
        if let Some(secret) = secret.filter(|text| !text.is_empty()) {
            keys.insert(provider.clone(), SecretString::from(secret));
        }
    }
    Ok(keys)
}

/// Resolves an API key using precedence: inline settings -> auth store -> env.
pub fn resolve_api_key(
    config_dir: &Path,
    provider_id: &str,
    configured: Option<&SecretString>,
    env_candidates: &[String],
) -> Result<SecretString, AuthError> {
    if let Some(secret) = configured
        && !secret.expose_secret().trim().is_empty()
    {
        return Ok(SecretString::from(secret.expose_secret().to_string()));
    }
    let store = AuthStore::load(config_dir)?;
    if let Some(secret) = store.get(provider_id) {
        return Ok(SecretString::from(secret.expose_secret().to_string()));
    }
    for name in env_candidates {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            continue;
        }
        if let Ok(value) = std::env::var(name)
            && !value.trim().is_empty()
        {
            return Ok(SecretString::from(value));
        }
    }
    Err(AuthError::Missing {
        provider: provider_id.to_string(),
        env_vars: env_candidates.to_vec(),
    })
}

struct FileLock {
    path: PathBuf,
}

impl FileLock {
    fn acquire(path: &Path) -> Result<Self, AuthError> {
        if let Some(parent) = path.parent() {
            qwen_types::paths::ensure_private_dir(parent).map_err(|source| AuthError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => {
                    return Ok(Self {
                        path: path.to_path_buf(),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if Instant::now() >= deadline {
                        return Err(AuthError::LockTimeout(path.to_path_buf()));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(source) => {
                    return Err(AuthError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_and_resolves_keys_privately() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = AuthStore::load(dir.path()).unwrap();
        store
            .set(
                "acme",
                SecretString::from("sk-test-secret-123456".to_string()),
            )
            .unwrap();
        let reloaded = AuthStore::load(dir.path()).unwrap();
        let key = resolve_api_key(dir.path(), "acme", None, &[]).unwrap();
        assert_eq!(key.expose_secret(), "sk-test-secret-123456");
        assert_eq!(reloaded.providers(), vec!["acme"]);
        assert!(!format!("{store:?}").contains("sk-test-secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join("auth.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn inline_key_takes_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let configured = SecretString::from("inline".to_string());
        let key = resolve_api_key(dir.path(), "acme", Some(&configured), &[]).unwrap();
        assert_eq!(key.expose_secret(), "inline");
    }

    #[test]
    fn rejects_symlinked_auth_file() {
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().join("real.json");
            fs::write(&real, "{}").unwrap();
            std::os::unix::fs::symlink(&real, dir.path().join("auth.json")).unwrap();
            assert!(AuthStore::load(dir.path()).is_err());
        }
    }
}
