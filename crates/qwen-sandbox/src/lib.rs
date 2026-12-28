//! Hardened subprocess execution helpers.
//!
//! Even though filesystem confinement backends (Landlock/Seatbelt/Job Objects)
//! are not yet enabled in this build, every process runs with a sanitized
//! environment, bounded output, explicit timeout, and process-group cleanup.
//! `SandboxReport` exposes enforced and unavailable controls so the CLI can
//! fail visibly instead of claiming sandboxing that is not active.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use qwen_types::redact::redact_secrets;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// Environment variables that are safe to inherit when present.
pub const SAFE_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SHELL",
    "SystemRoot",
    "COMSPEC",
    "PATHEXT",
];

/// Default maximum captured stdout/stderr bytes per stream.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 256 * 1024;

/// Description of a process invocation.
#[derive(Debug, Clone)]
pub struct ProcessRequest {
    /// Executable path or name.
    pub program: String,
    /// Explicit argument vector.
    pub args: Vec<String>,
    /// Working directory.
    pub cwd: PathBuf,
    /// Explicit extra environment variables.
    pub env: BTreeMap<String, String>,
    /// Optional stdin payload.
    pub stdin: Option<Vec<u8>>,
    /// Maximum wall-clock time.
    pub timeout: Duration,
    /// Maximum captured bytes per stream.
    pub max_output_bytes: usize,
}

impl ProcessRequest {
    /// Creates a request with default limits.
    pub fn new(program: impl Into<String>, cwd: &Path) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.to_path_buf(),
            env: BTreeMap::new(),
            stdin: None,
            timeout: Duration::from_secs(120),
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

/// Captured process result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessOutput {
    /// Exit code if the process exited normally.
    pub exit_code: Option<i32>,
    /// Whether execution succeeded (exit code 0 and not timed out).
    pub success: bool,
    /// Captured stdout (bounded, redacted).
    pub stdout: String,
    /// Captured stderr (bounded, redacted).
    pub stderr: String,
    /// Whether stdout or stderr was truncated.
    pub truncated: bool,
    /// Whether the timeout fired and the process was killed.
    pub timed_out: bool,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

/// Sandbox errors.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    /// Invalid request (missing cwd, empty program).
    #[error("invalid process request: {0}")]
    Invalid(String),
    /// I/O error spawning or communicating with the process.
    #[error("process execution error: {0}")]
    Io(#[from] std::io::Error),
}

/// Report of active and unavailable sandbox controls.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxReport {
    /// Controls currently enforced.
    pub enforced: Vec<String>,
    /// Controls unavailable in this build/platform.
    pub unavailable: Vec<String>,
}

/// Returns the current sandbox enforcement report.
pub fn sandbox_report() -> SandboxReport {
    SandboxReport {
        enforced: vec![
            "environment allowlist sanitization".to_string(),
            "output size cap".to_string(),
            "wall-clock timeout".to_string(),
            "process-group kill on timeout".to_string(),
            "explicit argv execution".to_string(),
        ],
        unavailable: vec![
            "filesystem confinement (Landlock/Seatbelt/Job Objects) is not enabled in this build"
                .to_string(),
        ],
    }
}

/// Builds a sanitized inherited environment plus explicit overrides.
pub fn sanitized_env(extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for key in SAFE_ENV_ALLOWLIST {
        if let Ok(value) = std::env::var(key)
            && !value.is_empty()
        {
            env.insert((*key).to_string(), value);
        }
    }
    for (key, value) in extra {
        env.insert(key.clone(), value.clone());
    }
    env
}

/// Runs a program with an explicit argument vector and no shell.
pub async fn run_process(request: ProcessRequest) -> Result<ProcessOutput, SandboxError> {
    if request.program.trim().is_empty() {
        return Err(SandboxError::Invalid("empty program".to_string()));
    }
    let cwd_metadata = std::fs::metadata(&request.cwd).map_err(|error| {
        SandboxError::Invalid(format!("invalid cwd {}: {error}", request.cwd.display()))
    })?;
    if !cwd_metadata.is_dir() {
        return Err(SandboxError::Invalid(format!(
            "cwd is not a directory: {}",
            request.cwd.display()
        )));
    }

    let max_output = request.max_output_bytes.max(1);
    let mut command = Command::new(&request.program);
    command
        .args(&request.args)
        .current_dir(&request.cwd)
        .env_clear()
        .envs(sanitized_env(&request.env))
        .stdin(if request.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        command.process_group(0);
    }

    let started = Instant::now();
    let mut child = command.spawn()?;
    let pid = child.id();

    if let Some(payload) = request.stdin
        && let Some(mut stdin) = child.stdin.take()
    {
        let writer = tokio::spawn(async move {
            let _ = stdin.write_all(&payload).await;
            let _ = stdin.shutdown().await;
        });
        // Do not await here so the child can start consuming; writer finishes independently.
        drop(writer);
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SandboxError::Io(std::io::Error::other("missing stdout pipe")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| SandboxError::Io(std::io::Error::other("missing stderr pipe")))?;
    let stdout_task = tokio::spawn(read_capped(stdout, max_output));
    let stderr_task = tokio::spawn(read_capped(stderr, max_output));

    let wait_result = tokio::time::timeout(request.timeout, child.wait()).await;
    let mut timed_out = false;
    let exit_code = match wait_result {
        Ok(status) => status?.code(),
        Err(_) => {
            timed_out = true;
            kill_process_tree(&mut child, pid).await;
            None
        }
    };

    let (stdout_bytes, stdout_truncated) = stdout_task
        .await
        .map_err(|error| SandboxError::Io(std::io::Error::other(error)))??;
    let (stderr_bytes, stderr_truncated) = stderr_task
        .await
        .map_err(|error| SandboxError::Io(std::io::Error::other(error)))??;

    let success = !timed_out && exit_code == Some(0);
    Ok(ProcessOutput {
        exit_code,
        success,
        stdout: redact_secrets(&String::from_utf8_lossy(&stdout_bytes)),
        stderr: redact_secrets(&String::from_utf8_lossy(&stderr_bytes)),
        truncated: stdout_truncated || stderr_truncated,
        timed_out,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// Runs a shell command string explicitly (only for contracts that require a
/// shell, such as the approved `bash` tool and command hooks).
pub async fn run_shell(
    command: &str,
    cwd: &Path,
    env: BTreeMap<String, String>,
    timeout: Duration,
    max_output_bytes: usize,
    stdin: Option<Vec<u8>>,
) -> Result<ProcessOutput, SandboxError> {
    #[cfg(windows)]
    let (program, args) = (
        "cmd".to_string(),
        vec!["/C".to_string(), command.to_string()],
    );
    #[cfg(not(windows))]
    let (program, args) = (
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string()),
        vec!["-c".to_string(), command.to_string()],
    );
    let mut request = ProcessRequest::new(program, cwd);
    request.args = args;
    request.env = env;
    request.timeout = timeout;
    request.max_output_bytes = max_output_bytes;
    request.stdin = stdin;
    run_process(request).await
}

async fn kill_process_tree(child: &mut tokio::process::Child, pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid
        && let Ok(raw) = i32::try_from(pid)
    {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(raw),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        if output.len() < limit {
            let remaining = limit - output.len();
            let take = remaining.min(read);
            output.extend_from_slice(&buffer[..take]);
            if take < read {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((output, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_sanitization_drops_api_keys() {
        // SAFETY: tests in this crate run single-threaded or tolerate env writes;
        // we only read the fixed allowlist result.
        let env = sanitized_env(&BTreeMap::new());
        assert!(!env.contains_key("OPENAI_API_KEY"));
        assert!(!env.contains_key("QWEN_API_KEY"));
        let mut extra = BTreeMap::new();
        extra.insert("FOO".to_string(), "bar".to_string());
        assert_eq!(
            sanitized_env(&extra).get("FOO").map(String::as_str),
            Some("bar")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn captures_output_and_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let output = run_shell(
            "cat",
            dir.path(),
            BTreeMap::new(),
            Duration::from_secs(5),
            1024,
            Some(b"hello".to_vec()),
        )
        .await
        .unwrap();
        assert!(output.success);
        assert_eq!(output.stdout, "hello");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn enforces_timeout_and_output_limit() {
        let dir = tempfile::tempdir().unwrap();
        let timed = run_shell(
            "sleep 5",
            dir.path(),
            BTreeMap::new(),
            Duration::from_millis(100),
            1024,
            None,
        )
        .await
        .unwrap();
        assert!(timed.timed_out);
        assert!(!timed.success);

        let big = run_shell(
            "yes | head -c 10000",
            dir.path(),
            BTreeMap::new(),
            Duration::from_secs(5),
            100,
            None,
        )
        .await
        .unwrap();
        assert!(big.truncated);
        assert!(big.stdout.len() <= 100);
    }
}
