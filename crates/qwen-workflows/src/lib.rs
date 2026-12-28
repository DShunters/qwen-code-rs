//! Cron-style scheduled tasks persisted under `<config_dir>/scheduled_tasks.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use qwen_types::paths::{ensure_private_dir, write_private_file_atomic};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// Maximum scheduled tasks.
pub const MAX_TASKS: usize = 256;
/// Minimum interval between runs in seconds.
pub const MIN_INTERVAL_SECONDS: u64 = 60;

/// Workflow errors.
#[derive(Debug, thiserror::Error)]
pub enum WorkflowError {
    /// Filesystem failure.
    #[error("workflow I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// Invalid task definition.
    #[error("invalid task: {0}")]
    Invalid(String),
}

/// A persisted scheduled task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledTask {
    /// Task id.
    pub id: String,
    /// Cron expression (5-field, limited syntax) or `@every Ns`.
    pub schedule: String,
    /// Prompt to execute when due.
    pub prompt: String,
    /// Creation time.
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Last run time.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_run_at: Option<OffsetDateTime>,
    /// Next scheduled run time.
    #[serde(with = "time::serde::rfc3339")]
    pub next_run_at: OffsetDateTime,
    /// Whether the task is enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

fn advance(now: OffsetDateTime, interval_seconds: u64) -> OffsetDateTime {
    let seconds = i64::try_from(interval_seconds).unwrap_or(i64::MAX);
    now.saturating_add(time::Duration::seconds(seconds))
}

/// Persistent task store.
#[derive(Debug, Clone)]
pub struct TaskStore {
    path: PathBuf,
}

impl TaskStore {
    /// Creates a store rooted at the config directory.
    pub fn new(config_dir: &Path) -> Self {
        Self {
            path: config_dir.join("scheduled_tasks.json"),
        }
    }

    /// Path of the backing JSON file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Lists tasks.
    pub fn list(&self) -> Result<Vec<ScheduledTask>, WorkflowError> {
        read_tasks(&self.path)
    }

    /// Adds a task with the given schedule and prompt.
    pub fn add(
        &self,
        schedule: &str,
        prompt: &str,
        now: OffsetDateTime,
    ) -> Result<ScheduledTask, WorkflowError> {
        let trimmed_prompt = prompt.trim();
        if trimmed_prompt.is_empty() || trimmed_prompt.len() > 16_384 {
            return Err(WorkflowError::Invalid(
                "prompt must be 1-16384 bytes".to_string(),
            ));
        }
        let interval = parse_schedule(schedule)?;
        let mut tasks = self.list()?;
        if tasks.len() >= MAX_TASKS {
            return Err(WorkflowError::Invalid(
                "too many scheduled tasks".to_string(),
            ));
        }
        let task = ScheduledTask {
            id: uuid::Uuid::new_v4().to_string(),
            schedule: schedule.trim().to_string(),
            prompt: trimmed_prompt.to_string(),
            created_at: now,
            last_run_at: None,
            next_run_at: advance(now, interval),
            enabled: true,
        };
        tasks.push(task.clone());
        write_tasks(&self.path, &tasks)?;
        Ok(task)
    }

    /// Removes a task by id.
    pub fn remove(&self, id: &str) -> Result<bool, WorkflowError> {
        let mut tasks = self.list()?;
        let before = tasks.len();
        tasks.retain(|task| task.id != id);
        if tasks.len() == before {
            return Ok(false);
        }
        write_tasks(&self.path, &tasks)?;
        Ok(true)
    }

    /// Enables or disables a task.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<bool, WorkflowError> {
        let mut tasks = self.list()?;
        let mut found = false;
        for task in &mut tasks {
            if task.id == id {
                task.enabled = enabled;
                found = true;
            }
        }
        if found {
            write_tasks(&self.path, &tasks)?;
        }
        Ok(found)
    }

    /// Returns tasks due at `now` and advances their next run time.
    pub fn take_due(&self, now: OffsetDateTime) -> Result<Vec<ScheduledTask>, WorkflowError> {
        let mut tasks = self.list()?;
        let mut due = Vec::new();
        let mut changed = false;
        for task in &mut tasks {
            if !task.enabled || task.next_run_at > now {
                continue;
            }
            let interval = parse_schedule(&task.schedule)?;
            due.push(task.clone());
            task.last_run_at = Some(now);
            task.next_run_at = advance(now, interval);
            changed = true;
        }
        if changed {
            write_tasks(&self.path, &tasks)?;
        }
        Ok(due)
    }
}

/// Parses supported schedule forms and returns interval seconds.
///
/// Supported: `@every <N><s|m|h>` and simple 5-field cron expressions where
/// fields are `*` or exact integers (validated ranges). Complex cron syntax is
/// rejected fail-closed.
pub fn parse_schedule(schedule: &str) -> Result<u64, WorkflowError> {
    let trimmed = schedule.trim();
    if let Some(rest) = trimmed.strip_prefix("@every") {
        let rest = rest.trim();
        let (digits, unit) = rest.split_at(rest.len().saturating_sub(1));
        let value: u64 = digits
            .trim()
            .parse()
            .map_err(|_| WorkflowError::Invalid("invalid @every interval".to_string()))?;
        let multiplier = match unit {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            _ => {
                return Err(WorkflowError::Invalid(
                    "unsupported @every unit".to_string(),
                ));
            }
        };
        let seconds = value.saturating_mul(multiplier);
        if seconds < MIN_INTERVAL_SECONDS {
            return Err(WorkflowError::Invalid(format!(
                "minimum interval is {MIN_INTERVAL_SECONDS} seconds"
            )));
        }
        return Ok(seconds.max(MIN_INTERVAL_SECONDS));
    }
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(WorkflowError::Invalid(
            "schedule must be a 5-field cron expression or @every N(s|m|h)".to_string(),
        ));
    }
    let ranges = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 6)];
    for (field, (min, max)) in fields.iter().zip(ranges) {
        if *field == "*" {
            continue;
        }
        let value: u32 = field
            .parse()
            .map_err(|_| WorkflowError::Invalid(format!("unsupported cron field '{field}'")))?;
        if value < min || value > max {
            return Err(WorkflowError::Invalid(format!(
                "cron field '{field}' out of range {min}-{max}"
            )));
        }
    }
    // Simple schedules are evaluated as a conservative hourly interval so tasks
    // run; exact cron matching refinement is tracked in the parity matrix.
    Ok(3600)
}

fn read_tasks(path: &Path) -> Result<Vec<ScheduledTask>, WorkflowError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(WorkflowError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    if metadata.file_type().is_symlink() || metadata.len() > 4 * 1024 * 1024 {
        return Err(WorkflowError::Invalid(
            "task store is a symlink or too large".to_string(),
        ));
    }
    let bytes = fs::read(path).map_err(|source| WorkflowError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| WorkflowError::Invalid(format!("corrupt task store: {error}")))
}

fn write_tasks(path: &Path, tasks: &[ScheduledTask]) -> Result<(), WorkflowError> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent).map_err(|source| WorkflowError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let bytes = serde_json::to_vec_pretty(tasks)
        .map_err(|error| WorkflowError::Invalid(error.to_string()))?;
    write_private_file_atomic(path, &bytes).map_err(|source| WorkflowError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_parser_validates_and_rejects() {
        assert_eq!(parse_schedule("@every 5m").unwrap(), 300);
        assert!(parse_schedule("*/5 * * * *").is_err());
        assert_eq!(parse_schedule("0 12 * * *").unwrap(), 3600);
        assert!(parse_schedule("@every 1s").is_err());
        assert!(parse_schedule("bad").is_err());
    }

    #[test]
    fn add_take_due_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::new(dir.path());
        let now = qwen_types::timestamp::now();
        let task = store.add("@every 1m", "say hi", now).unwrap();
        assert!(store.take_due(now).unwrap().is_empty());
        let due = store
            .take_due(now.saturating_add(time::Duration::seconds(61)))
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, task.id);
        assert!(store.remove(&task.id).unwrap());
        assert!(store.list().unwrap().is_empty());
    }
}
