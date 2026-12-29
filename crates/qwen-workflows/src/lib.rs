//! Cron-style scheduled tasks persisted under `<config_dir>/scheduled_tasks.json`.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use qwen_types::paths::{ensure_private_dir, write_private_file_atomic};
use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime, Time, UtcOffset};

/// Maximum scheduled tasks.
pub const MAX_TASKS: usize = 256;
/// Minimum interval between runs in seconds.
pub const MIN_INTERVAL_SECONDS: u64 = 60;
/// Maximum search window for the next cron match (366 days of minutes).
pub const MAX_CRON_LOOKAHEAD_MINUTES: u32 = 366 * 24 * 60;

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

/// Expanded five-field cron expression.
///
/// Each field contains a sorted, deduplicated list of valid values. Day of
/// week uses 0 for Sunday; the alias `7` is normalized to `0` during parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronFields {
    /// Minutes (0-59).
    pub minute: Vec<u8>,
    /// Hours (0-23).
    pub hour: Vec<u8>,
    /// Days of month (1-31).
    pub day_of_month: Vec<u8>,
    /// Months (1-12).
    pub month: Vec<u8>,
    /// Days of week (0-6, Sunday = 0).
    pub day_of_week: Vec<u8>,
}

/// Parsed schedule: a fixed interval or a five-field cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schedule {
    /// Fixed interval in seconds (`@every N<s|m|h>`).
    Every(u64),
    /// Standard five-field cron expression.
    Cron(CronFields),
}

impl Schedule {
    /// Computes the next run strictly after `from` in the given UTC offset.
    ///
    /// Returns `None` when a cron expression has no reachable match within
    /// 366 days (for example `0 0 31 2 *`).
    pub fn next_after(&self, from: OffsetDateTime, offset: UtcOffset) -> Option<OffsetDateTime> {
        match self {
            Self::Every(seconds) => {
                let seconds = i64::try_from(*seconds).ok()?;
                from.checked_add(time::Duration::seconds(seconds))
            }
            Self::Cron(fields) => compute_next_cron_run(fields, from, offset),
        }
    }
}

/// A persisted scheduled task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledTask {
    /// Task id.
    pub id: String,
    /// Cron expression (standard 5-field subset) or `@every N(s|m|h)`.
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

fn current_local_offset() -> UtcOffset {
    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC)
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

    /// Adds a task with the given schedule and prompt using the local timezone.
    pub fn add(
        &self,
        schedule: &str,
        prompt: &str,
        now: OffsetDateTime,
    ) -> Result<ScheduledTask, WorkflowError> {
        self.add_with_offset(schedule, prompt, now, current_local_offset())
    }

    /// Adds a task using an explicit UTC offset for cron evaluation.
    pub fn add_with_offset(
        &self,
        schedule: &str,
        prompt: &str,
        now: OffsetDateTime,
        offset: UtcOffset,
    ) -> Result<ScheduledTask, WorkflowError> {
        let trimmed_prompt = prompt.trim();
        if trimmed_prompt.is_empty() || trimmed_prompt.len() > 16_384 {
            return Err(WorkflowError::Invalid(
                "prompt must be 1-16384 bytes".to_string(),
            ));
        }
        let parsed = parse_schedule(schedule)?;
        let next_run_at = parsed.next_after(now, offset).ok_or_else(|| {
            WorkflowError::Invalid("schedule has no reachable next run within 366 days".to_string())
        })?;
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
            next_run_at,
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

    /// Returns tasks due at `now` and advances their next run time using the local timezone.
    pub fn take_due(&self, now: OffsetDateTime) -> Result<Vec<ScheduledTask>, WorkflowError> {
        self.take_due_with_offset(now, current_local_offset())
    }

    /// Returns tasks due at `now` and advances them using an explicit UTC offset.
    pub fn take_due_with_offset(
        &self,
        now: OffsetDateTime,
        offset: UtcOffset,
    ) -> Result<Vec<ScheduledTask>, WorkflowError> {
        let mut tasks = self.list()?;
        let mut due = Vec::new();
        let mut changed = false;
        for task in &mut tasks {
            if !task.enabled || task.next_run_at > now {
                continue;
            }
            let schedule = parse_schedule(&task.schedule)?;
            let next = schedule.next_after(now, offset).ok_or_else(|| {
                WorkflowError::Invalid(format!(
                    "schedule '{}' has no reachable next run within 366 days",
                    task.schedule
                ))
            })?;
            due.push(task.clone());
            task.last_run_at = Some(now);
            task.next_run_at = next;
            changed = true;
        }
        if changed {
            write_tasks(&self.path, &tasks)?;
        }
        Ok(due)
    }
}

/// Parses supported schedule forms into a [`Schedule`].
///
/// Supported forms:
/// - `@every <N><s|m|h>` with a minimum interval of 60 seconds.
/// - Standard 5-field cron: `minute hour day-of-month month day-of-week`.
///   Fields support `*`, `N`, `*/N`, `N-M`, `N-M/S`, and comma-separated lists.
///   Day-of-week `7` is accepted as a Sunday alias. Names, `L`, `W`, and `?`
///   are rejected fail-closed.
pub fn parse_schedule(schedule: &str) -> Result<Schedule, WorkflowError> {
    let trimmed = schedule.trim();
    if trimmed.is_empty() {
        return Err(WorkflowError::Invalid("schedule is empty".to_string()));
    }
    if let Some(rest) = trimmed.strip_prefix("@every") {
        return parse_every(rest.trim()).map(Schedule::Every);
    }
    if trimmed.starts_with('@') {
        return Err(WorkflowError::Invalid(
            "unsupported @ schedule; use @every N(s|m|h) or a 5-field cron expression".to_string(),
        ));
    }
    parse_cron(trimmed).map(Schedule::Cron)
}

fn parse_every(rest: &str) -> Result<u64, WorkflowError> {
    if rest.is_empty() {
        return Err(WorkflowError::Invalid(
            "invalid @every interval: missing value".to_string(),
        ));
    }
    let (digits, multiplier) = if let Some(value) = rest.strip_suffix('s') {
        (value, 1_u64)
    } else if let Some(value) = rest.strip_suffix('m') {
        (value, 60_u64)
    } else if let Some(value) = rest.strip_suffix('h') {
        (value, 3600_u64)
    } else {
        return Err(WorkflowError::Invalid(
            "unsupported @every unit; use s, m, or h".to_string(),
        ));
    };
    let value: u64 = digits
        .trim()
        .parse()
        .map_err(|_| WorkflowError::Invalid("invalid @every interval".to_string()))?;
    let seconds = value
        .checked_mul(multiplier)
        .ok_or_else(|| WorkflowError::Invalid("@every interval is too large".to_string()))?;
    if seconds < MIN_INTERVAL_SECONDS {
        return Err(WorkflowError::Invalid(format!(
            "minimum interval is {MIN_INTERVAL_SECONDS} seconds"
        )));
    }
    Ok(seconds)
}

fn parse_cron(expression: &str) -> Result<CronFields, WorkflowError> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(WorkflowError::Invalid(
            "schedule must be a 5-field cron expression or @every N(s|m|h)".to_string(),
        ));
    }
    let ranges = [
        (0_u32, 59_u32, false),
        (0, 23, false),
        (1, 31, false),
        (1, 12, false),
        (0, 6, true),
    ];
    let mut expanded = Vec::with_capacity(5);
    for (field, (min, max, is_dow)) in fields.iter().zip(ranges) {
        expanded.push(expand_field(field, min, max, is_dow)?);
    }
    let mut values = expanded.into_iter();
    let minute = values.next().unwrap_or_default();
    let hour = values.next().unwrap_or_default();
    let day_of_month = values.next().unwrap_or_default();
    let month = values.next().unwrap_or_default();
    let day_of_week = values.next().unwrap_or_default();
    Ok(CronFields {
        minute,
        hour,
        day_of_month,
        month,
        day_of_week,
    })
}

fn expand_field(field: &str, min: u32, max: u32, is_dow: bool) -> Result<Vec<u8>, WorkflowError> {
    let invalid = || WorkflowError::Invalid(format!("unsupported cron field '{field}'"));
    if field.is_empty() {
        return Err(invalid());
    }
    let mut out = BTreeSet::new();
    for part in field.split(',') {
        if part.is_empty() {
            return Err(invalid());
        }
        if let Some(step_part) = part.strip_prefix('*') {
            let step = if step_part.is_empty() {
                1
            } else if let Some(step_text) = step_part.strip_prefix('/') {
                parse_step(step_text, field)?
            } else {
                return Err(invalid());
            };
            let mut value = min;
            while value <= max {
                out.insert(u8::try_from(value).map_err(|_| invalid())?);
                let next = value.saturating_add(step);
                if next <= value || next > max {
                    break;
                }
                value = next;
            }
            continue;
        }

        let (base, step) = if let Some((base, step_text)) = part.split_once('/') {
            (base, Some(parse_step(step_text, field)?))
        } else {
            (part, None)
        };
        if let Some((lo_text, hi_text)) = base.split_once('-') {
            let lo = parse_number(lo_text, field)?;
            let hi = parse_number(hi_text, field)?;
            let step = step.unwrap_or(1);
            let effective_max = if is_dow { 7 } else { max };
            if lo > hi || lo < min || hi > effective_max {
                return Err(WorkflowError::Invalid(format!(
                    "cron field '{field}' out of range {min}-{effective_max}"
                )));
            }
            let mut value = lo;
            while value <= hi {
                let normalized = if is_dow && value == 7 { 0 } else { value };
                out.insert(u8::try_from(normalized).map_err(|_| invalid())?);
                let next = value.saturating_add(step);
                if next <= value || next > hi {
                    break;
                }
                value = next;
            }
            continue;
        }

        if step.is_some() {
            return Err(invalid());
        }
        let mut value = parse_number(base, field)?;
        if is_dow && value == 7 {
            value = 0;
        }
        if value < min || value > max {
            return Err(WorkflowError::Invalid(format!(
                "cron field '{field}' out of range {min}-{max}"
            )));
        }
        out.insert(u8::try_from(value).map_err(|_| invalid())?);
    }
    if out.is_empty() {
        return Err(invalid());
    }
    Ok(out.into_iter().collect())
}

fn parse_number(text: &str, field: &str) -> Result<u32, WorkflowError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(WorkflowError::Invalid(format!(
            "unsupported cron field '{field}'"
        )));
    }
    text.parse::<u32>()
        .map_err(|_| WorkflowError::Invalid(format!("cron field '{field}' out of range")))
}

fn parse_step(text: &str, field: &str) -> Result<u32, WorkflowError> {
    let step = parse_number(text, field)?;
    if step == 0 {
        return Err(WorkflowError::Invalid(format!(
            "cron field '{field}' step must be at least 1"
        )));
    }
    Ok(step)
}

/// Computes the next cron run strictly after `from` in the given UTC offset.
///
/// Standard Vixie-style day semantics apply: when both day-of-month and
/// day-of-week are constrained, either matching is sufficient. The search is
/// bounded to 366 days and returns `None` if no match exists.
pub fn compute_next_cron_run(
    fields: &CronFields,
    from: OffsetDateTime,
    offset: UtcOffset,
) -> Option<OffsetDateTime> {
    let local_from = from.to_offset(offset);
    let mut candidate = local_from
        .replace_second(0)
        .ok()?
        .replace_nanosecond(0)
        .ok()?
        .checked_add(time::Duration::minutes(1))?;
    let dom_wild = fields.day_of_month.len() == 31;
    let dow_wild = fields.day_of_week.len() == 7;

    for _ in 0..MAX_CRON_LOOKAHEAD_MINUTES {
        let month = u8::from(candidate.month());
        if fields.month.binary_search(&month).is_err() {
            candidate = start_of_next_month(candidate, offset)?;
            continue;
        }

        let day = candidate.day();
        let weekday = candidate.weekday().number_days_from_sunday();
        let day_matches = match (dom_wild, dow_wild) {
            (true, true) => true,
            (true, false) => fields.day_of_week.binary_search(&weekday).is_ok(),
            (false, true) => fields.day_of_month.binary_search(&day).is_ok(),
            (false, false) => {
                fields.day_of_month.binary_search(&day).is_ok()
                    || fields.day_of_week.binary_search(&weekday).is_ok()
            }
        };
        if !day_matches {
            candidate = start_of_next_day(candidate, offset)?;
            continue;
        }

        let hour = candidate.hour();
        if fields.hour.binary_search(&hour).is_err() {
            candidate = start_of_next_hour(candidate, offset)?;
            continue;
        }

        let minute = candidate.minute();
        if fields.minute.binary_search(&minute).is_err() {
            candidate = candidate.checked_add(time::Duration::minutes(1))?;
            continue;
        }
        return Some(candidate);
    }
    None
}

fn start_of_next_month(datetime: OffsetDateTime, offset: UtcOffset) -> Option<OffsetDateTime> {
    let date = datetime.date();
    let (year, month) = if date.month() == Month::December {
        (date.year().checked_add(1)?, Month::January)
    } else {
        (date.year(), date.month().next())
    };
    let next = Date::from_calendar_date(year, month, 1).ok()?;
    Some(next.with_time(Time::MIDNIGHT).assume_offset(offset))
}

fn start_of_next_day(datetime: OffsetDateTime, offset: UtcOffset) -> Option<OffsetDateTime> {
    let next = datetime.date().next_day()?;
    Some(next.with_time(Time::MIDNIGHT).assume_offset(offset))
}

fn start_of_next_hour(datetime: OffsetDateTime, offset: UtcOffset) -> Option<OffsetDateTime> {
    let hour = datetime.hour();
    if hour >= 23 {
        return start_of_next_day(datetime, offset);
    }
    let time = Time::from_hms(hour + 1, 0, 0).ok()?;
    Some(datetime.date().with_time(time).assume_offset(offset))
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

    fn utc(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> OffsetDateTime {
        let month = Month::try_from(month).expect("month");
        Date::from_calendar_date(year, month, day)
            .expect("date")
            .with_hms(hour, minute, second)
            .expect("time")
            .assume_utc()
    }

    fn plus_three(datetime: OffsetDateTime) -> OffsetDateTime {
        datetime.to_offset(UtcOffset::from_hms(3, 0, 0).expect("offset"))
    }

    fn cron(schedule: &str) -> CronFields {
        match parse_schedule(schedule).expect("valid schedule") {
            Schedule::Cron(fields) => fields,
            Schedule::Every(_) => panic!("expected cron schedule"),
        }
    }

    #[test]
    fn schedule_parser_validates_and_rejects() {
        assert_eq!(parse_schedule("@every 5m").unwrap(), Schedule::Every(300));
        assert_eq!(parse_schedule("@every 1h").unwrap(), Schedule::Every(3600));
        assert!(matches!(
            parse_schedule("*/5 * * * *").unwrap(),
            Schedule::Cron(_)
        ));
        assert!(parse_schedule("@every 1s").is_err());
        assert!(parse_schedule("@every 60").is_err());
        assert!(parse_schedule("@daily").is_err());
        assert!(parse_schedule("bad").is_err());
        assert!(parse_schedule("").is_err());
    }

    #[test]
    fn parses_cron_fields_and_sunday_alias() {
        let every_five = cron("*/5 * * * *");
        assert_eq!(
            every_five.minute,
            vec![0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55]
        );
        assert_eq!(every_five.hour.len(), 24);
        assert_eq!(every_five.day_of_month.len(), 31);
        assert_eq!(every_five.month.len(), 12);
        assert_eq!(every_five.day_of_week.len(), 7);

        let monday = cron("0 9 * * 1");
        assert_eq!(monday.minute, vec![0]);
        assert_eq!(monday.hour, vec![9]);
        assert_eq!(monday.day_of_week, vec![1]);

        let sunday = cron("0 9 * * 7");
        assert_eq!(sunday.day_of_week, vec![0]);

        let weekend = cron("0 9 * * 5-7");
        assert_eq!(weekend.day_of_week, vec![0, 5, 6]);

        let list = cron("0 9 * * 1,3,5");
        assert_eq!(list.day_of_week, vec![1, 3, 5]);

        let stepped = cron("0 8-17/2 * * 1-5");
        assert_eq!(stepped.hour, vec![8, 10, 12, 14, 16]);
        assert_eq!(stepped.day_of_week, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn rejects_unsupported_cron_syntax() {
        for bad in [
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "5-1 * * * *",
            "1,,2 * * * *",
            "1-2/0 * * * *",
            "MON * * * *",
            "* * * * ?",
            "* * L * *",
            "* * 15W * *",
            "*/5x * * * *",
        ] {
            assert!(parse_schedule(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn computes_next_runs_exactly() {
        let zone = UtcOffset::UTC;
        let fields = cron("*/5 * * * *");
        let from = utc(2026, 1, 1, 10, 2, 30);
        assert_eq!(
            compute_next_cron_run(&fields, from, zone).unwrap(),
            utc(2026, 1, 1, 10, 5, 0)
        );
        let exact = utc(2026, 1, 1, 10, 5, 0);
        assert_eq!(
            compute_next_cron_run(&fields, exact, zone).unwrap(),
            utc(2026, 1, 1, 10, 10, 0)
        );
    }

    #[test]
    fn computes_weekday_and_or_semantics() {
        let zone = UtcOffset::UTC;
        let monday = cron("0 9 * * 1");
        let from = utc(2026, 1, 4, 10, 0, 0);
        assert_eq!(
            compute_next_cron_run(&monday, from, zone).unwrap(),
            utc(2026, 1, 5, 9, 0, 0)
        );

        // 2026-01-01 is Thursday; `0 0 13 * 5` matches Friday (DOW) first.
        let either = cron("0 0 13 * 5");
        let from = utc(2026, 1, 1, 0, 0, 0);
        assert_eq!(
            compute_next_cron_run(&either, from, zone).unwrap(),
            utc(2026, 1, 2, 0, 0, 0)
        );
        // After Friday the 9th, the next match is the 13th (DOM) before the 16th.
        let from = utc(2026, 1, 9, 0, 0, 0);
        assert_eq!(
            compute_next_cron_run(&either, from, zone).unwrap(),
            utc(2026, 1, 13, 0, 0, 0)
        );
    }

    #[test]
    fn respects_offset_and_handles_unreachable() {
        let zone = UtcOffset::from_hms(3, 0, 0).unwrap();
        let fields = cron("0 9 * * *");
        let from = utc(2026, 1, 1, 5, 30, 0);
        assert_eq!(
            compute_next_cron_run(&fields, from, zone).unwrap(),
            plus_three(utc(2026, 1, 1, 6, 0, 0))
        );
        let unreachable = cron("0 0 31 2 *");
        assert!(compute_next_cron_run(&unreachable, from, zone).is_none());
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

    #[test]
    fn cron_task_advances_to_exact_next_slot() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::new(dir.path());
        let zone = UtcOffset::UTC;
        let now = utc(2026, 1, 1, 10, 2, 30);
        let task = store
            .add_with_offset("*/5 * * * *", "check", now, zone)
            .unwrap();
        assert_eq!(task.next_run_at, utc(2026, 1, 1, 10, 5, 0));
        assert!(
            store
                .take_due_with_offset(utc(2026, 1, 1, 10, 4, 59), zone)
                .unwrap()
                .is_empty()
        );
        let due = store
            .take_due_with_offset(utc(2026, 1, 1, 10, 5, 0), zone)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(
            store.list().unwrap()[0].next_run_at,
            utc(2026, 1, 1, 10, 10, 0)
        );
    }

    #[test]
    fn rejects_unreachable_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::new(dir.path());
        let zone = UtcOffset::UTC;
        let now = utc(2026, 1, 1, 0, 0, 0);
        assert!(
            store
                .add_with_offset("0 0 31 2 *", "never", now, zone)
                .is_err()
        );
    }
}
