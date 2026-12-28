//! Structured logging and persisted diagnostic logs with redaction.
//!
//! Diagnostics are written to persisted run/session logs instead of raw stdout
//! so headless/stream-json output channels stay clean.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use qwen_types::paths::ensure_private_dir;
use qwen_types::{redact_secrets, sanitize_terminal_text};
use serde_json::{Value, json};

/// Logging errors.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// Filesystem error.
    #[error("log I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// JSON serialization error.
    #[error("log serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Installs a stderr tracing subscriber once. Repeated calls are harmless.
pub fn init_tracing(debug: bool) {
    let default_filter = if debug { "debug" } else { "info" };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_filter));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_target(false)
        .try_init();
}

/// Process-level run logger writing JSON lines to `qwen.log`.
#[derive(Debug, Clone)]
pub struct RunLogger {
    path: PathBuf,
}

impl RunLogger {
    /// Creates a run logger under `<config_dir>/logs/runs/<run_id>/qwen.log`.
    pub fn new(config_dir: &Path, run_id: &str) -> Result<Self, TelemetryError> {
        let safe_run_id = sanitize_component(run_id);
        let dir = config_dir.join("logs").join("runs").join(safe_run_id);
        ensure_private_dir(&dir).map_err(|source| TelemetryError::Io {
            path: dir.clone(),
            source,
        })?;
        let path = dir.join("qwen.log");
        ensure_private_file(&path)?;
        Ok(Self { path })
    }

    /// Path of the run log file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes an informational event.
    pub fn info(&self, event: &str, fields: Value) {
        let _ = self.write("info", event, &fields);
    }

    /// Writes a warning event.
    pub fn warn(&self, event: &str, fields: Value) {
        let _ = self.write("warn", event, &fields);
        tracing::warn!("{event}");
    }

    /// Writes an error event.
    pub fn error(&self, event: &str, fields: Value) {
        let _ = self.write("error", event, &fields);
        tracing::error!("{event}");
    }

    fn write(&self, level: &str, event: &str, fields: &Value) -> Result<(), TelemetryError> {
        let record = json!({
            "timestamp": qwen_types::timestamp::now_rfc3339(),
            "level": level,
            "event": redact_secrets(event),
            "fields": qwen_types::redact::redact_value(fields),
        });
        append_line(&self.path, &record)
    }
}

/// Session-level event logger writing structured JSONL segments.
#[derive(Debug, Clone)]
pub struct SessionLogger {
    path: PathBuf,
}

impl SessionLogger {
    /// Creates a session logger under `logs/sessions/<project>/<session>/segments/<run>.jsonl`.
    pub fn new(
        config_dir: &Path,
        project_id: &str,
        session_id: &str,
        run_id: &str,
    ) -> Result<Self, TelemetryError> {
        let dir = config_dir
            .join("logs")
            .join("sessions")
            .join(sanitize_component(project_id))
            .join(sanitize_component(session_id))
            .join("segments");
        ensure_private_dir(&dir).map_err(|source| TelemetryError::Io {
            path: dir.clone(),
            source,
        })?;
        let path = dir.join(format!("{}.jsonl", sanitize_component(run_id)));
        ensure_private_file(&path)?;
        Ok(Self { path })
    }

    /// Path of the session log segment.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends a session event with redacted/sanitized payload.
    pub fn event(&self, kind: &str, fields: Value) -> Result<(), TelemetryError> {
        let record = json!({
            "timestamp": qwen_types::timestamp::now_rfc3339(),
            "kind": sanitize_terminal_text(kind),
            "fields": qwen_types::redact::redact_value(&fields),
        });
        append_line(&self.path, &record)
    }
}

fn append_line(path: &Path, value: &Value) -> Result<(), TelemetryError> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|source| TelemetryError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    file.write_all(line.as_bytes())
        .map_err(|source| TelemetryError::Io {
            path: path.to_path_buf(),
            source,
        })
}

fn ensure_private_file(path: &Path) -> Result<(), TelemetryError> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        return Err(TelemetryError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidInput, "refusing symlink log file"),
        });
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|source| TelemetryError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

fn sanitize_component(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "default".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_logger_redacts_secrets_and_sets_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let logger = RunLogger::new(dir.path(), "run-1").unwrap();
        logger.info(
            "provider.request",
            json!({"authorization": "Bearer supersecrettoken12345"}),
        );
        let content = fs::read_to_string(logger.path()).unwrap();
        assert!(!content.contains("supersecrettoken12345"));
        assert!(content.contains("[REDACTED]"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(logger.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn session_logger_writes_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let logger = SessionLogger::new(dir.path(), "proj", "sess", "run").unwrap();
        logger.event("turn_start", json!({"ok": true})).unwrap();
        logger.event("turn_end", json!({"ok": true})).unwrap();
        let content = fs::read_to_string(logger.path()).unwrap();
        assert_eq!(content.lines().count(), 2);
        for line in content.lines() {
            let _: Value = serde_json::from_str(line).unwrap();
        }
    }
}
