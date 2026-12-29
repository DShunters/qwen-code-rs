//! External editor resolution and buffer round-trip for the rich TUI.
//!
//! Editor command lines are split into argv without a shell, so model or user
//! prompt text is never interpreted as shell syntax. The draft is written to a
//! private temporary directory, the editor inherits the terminal only for
//! terminal editors, and the edited file is size-checked and sanitized by the
//! caller before replacing the composer.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Stdio;

use crossterm::cursor::Show;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use qwen_types::paths::write_private_file_atomic;
use tokio::process::Command;

const MAX_EDITOR_BYTES: u64 = 1024 * 1024;
const NO_EDITOR_MESSAGE: &str =
    "No editor available. Set $VISUAL or $EDITOR (for example, export EDITOR=vim).";

/// Resolved external editor invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedEditor {
    executable: String,
    args: Vec<String>,
    is_terminal: bool,
    display_name: String,
}

/// External editor failures.
#[derive(Debug, thiserror::Error)]
pub enum EditorError {
    /// No editor could be resolved from configuration or PATH.
    #[error("{0}")]
    Unavailable(&'static str),
    /// Filesystem or terminal I/O failure.
    #[error("editor I/O error: {0}")]
    Io(#[from] io::Error),
    /// Editor exited unsuccessfully.
    #[error("{0}")]
    Exited(String),
    /// Edited file exceeded the bounded read limit.
    #[error("edited buffer is too large (limit {MAX_EDITOR_BYTES} bytes)")]
    TooLarge,
}

/// Opens `text` in the configured external editor and returns the edited text.
///
/// A single trailing newline added by editors at EOF is removed, matching the
/// upstream behavior. The caller is responsible for sanitizing the result.
pub async fn edit_buffer(text: &str) -> Result<String, EditorError> {
    let editor = resolve_external_editor().ok_or(EditorError::Unavailable(NO_EDITOR_MESSAGE))?;
    edit_with_editor(&editor, text).await
}

async fn edit_with_editor(editor: &ResolvedEditor, text: &str) -> Result<String, EditorError> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("buffer.md");
    write_private_file_atomic(&path, text.as_bytes())?;

    if editor.is_terminal {
        if let Err(error) = suspend_terminal() {
            let _ = resume_terminal();
            return Err(EditorError::Io(error));
        }
        let result = run_editor_process(editor, &path).await;
        let resume = resume_terminal();
        if let Err(error) = resume {
            return Err(EditorError::Io(error));
        }
        result?;
    } else {
        run_editor_process(editor, &path).await?;
    }

    read_edited_text(&path)
}

fn suspend_terminal() -> io::Result<()> {
    disable_raw_mode()?;
    execute!(
        io::stdout(),
        DisableBracketedPaste,
        LeaveAlternateScreen,
        Show
    )
}

fn resume_terminal() -> io::Result<()> {
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)
}

async fn run_editor_process(editor: &ResolvedEditor, path: &Path) -> Result<(), EditorError> {
    let mut command = Command::new(&editor.executable);
    command.args(&editor.args).arg(path);
    if editor.is_terminal {
        command
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
    } else {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }
    let status = command.status().await?;
    if !status.success() {
        return Err(EditorError::Exited(format!(
            "{} exited with {}. Check $VISUAL/$EDITOR.",
            editor.display_name, status
        )));
    }
    Ok(())
}

fn read_edited_text(path: &Path) -> Result<String, EditorError> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(EditorError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "editor replaced the buffer file with a symlink",
        )));
    }
    if !metadata.file_type().is_file() {
        return Err(EditorError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "editor replaced the buffer file with a non-regular file",
        )));
    }
    if metadata.len() > MAX_EDITOR_BYTES {
        return Err(EditorError::TooLarge);
    }
    let raw = fs::read_to_string(path)?;
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.strip_suffix('\n').unwrap_or(&normalized);
    Ok(trimmed.to_string())
}

fn resolve_external_editor() -> Option<ResolvedEditor> {
    if let Some(editor) = resolve_env_editor() {
        return Some(editor);
    }
    probe_external_editor()
}

fn resolve_env_editor() -> Option<ResolvedEditor> {
    let visual = std::env::var("VISUAL").ok();
    let editor = std::env::var("EDITOR").ok();
    resolve_from_values(visual.as_deref(), editor.as_deref())
}

fn resolve_from_values(visual: Option<&str>, editor: Option<&str>) -> Option<ResolvedEditor> {
    let command = [visual, editor]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|candidate| !candidate.is_empty())?;
    parse_editor_command(command)
}

fn parse_editor_command(command: &str) -> Option<ResolvedEditor> {
    let mut parts = command.split_whitespace();
    let executable = parts.next()?.to_string();
    if executable.is_empty() {
        return None;
    }
    let mut args: Vec<String> = parts.map(ToOwned::to_owned).collect();
    let name = command_basename(&executable);
    let wait_flag = gui_wait_flag(&name);
    let is_gui = wait_flag.is_some();
    if let Some(flag) = wait_flag {
        if !args.iter().any(|arg| arg == "-w" || arg == "--wait") {
            args.push(flag.to_string());
        }
    } else if is_vimlike(&name) {
        args.push("-i".to_string());
        args.push("NONE".to_string());
    }
    let display_name = if name.is_empty() {
        executable.clone()
    } else {
        name
    };
    Some(ResolvedEditor {
        executable,
        args,
        is_terminal: !is_gui,
        display_name,
    })
}

fn command_basename(executable: &str) -> String {
    let name = executable.rsplit(['/', '\\']).next().unwrap_or(executable);
    let lower = name.to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    lower
}

fn gui_wait_flag(name: &str) -> Option<&'static str> {
    match name {
        "code" | "code-insiders" | "codium" | "vscodium" | "cursor" | "windsurf" | "zed"
        | "zeditor" | "atom" | "agy" | "antigravity" => Some("--wait"),
        "subl" | "sublime_text" => Some("-w"),
        _ => None,
    }
}

fn is_vimlike(name: &str) -> bool {
    matches!(name, "vi" | "vim" | "nvim")
}

fn probe_external_editor() -> Option<ResolvedEditor> {
    let mut candidates = Vec::new();
    if let Some(host) = host_gui_command() {
        candidates.push(host);
    }
    candidates.extend(["code", "cursor", "windsurf", "vim", "vi", "nano"]);
    candidates
        .into_iter()
        .find(|candidate| command_exists(candidate))
        .and_then(parse_editor_command)
        .or_else(platform_fallback_editor)
}

fn host_gui_command() -> Option<&'static str> {
    let host = std::env::var("VSCODE_GIT_ASKPASS_NODE")
        .or_else(|_| std::env::var("VSCODE_GIT_ASKPASS_MAIN"))
        .ok()?;
    let lower = host.to_ascii_lowercase();
    if lower.contains("cursor") {
        Some("cursor")
    } else if lower.contains("windsurf") {
        Some("windsurf")
    } else if lower.contains("vscodium") {
        Some("codium")
    } else if lower.contains("antigravity") {
        Some("agy")
    } else {
        Some("code")
    }
}

#[cfg(windows)]
fn platform_fallback_editor() -> Option<ResolvedEditor> {
    Some(ResolvedEditor {
        executable: "notepad".to_string(),
        args: Vec::new(),
        is_terminal: false,
        display_name: "Notepad".to_string(),
    })
}

#[cfg(not(windows))]
const fn platform_fallback_editor() -> Option<ResolvedEditor> {
    None
}

fn command_exists(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| executable_in_dir(&dir, name))
}

#[cfg(windows)]
fn executable_in_dir(dir: &Path, name: &str) -> bool {
    let path_ext = std::env::var_os("PATHEXT")
        .unwrap_or_else(|| std::ffi::OsString::from(".COM;.EXE;.BAT;.CMD"));
    path_ext
        .to_string_lossy()
        .split(';')
        .filter(|ext| !ext.is_empty())
        .any(|ext| is_executable_file(&dir.join(format!("{name}{ext}"))))
}

#[cfg(not(windows))]
fn executable_in_dir(dir: &Path, name: &str) -> bool {
    is_executable_file(&dir.join(name))
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_visual_over_editor_and_skips_empty() {
        let visual = resolve_from_values(Some("nano"), Some("vim")).expect("visual wins");
        assert_eq!(visual.executable, "nano");
        assert_eq!(visual.args, Vec::<String>::new());
        assert!(visual.is_terminal);

        let fallback = resolve_from_values(Some("   "), Some("code")).expect("editor fallback");
        assert_eq!(fallback.executable, "code");
        assert_eq!(fallback.args, vec!["--wait"]);
        assert!(!fallback.is_terminal);

        assert!(resolve_from_values(None, None).is_none());
        assert!(resolve_from_values(Some(""), Some("  ")).is_none());
    }

    #[test]
    fn matches_editor_names_and_wait_flags() {
        let vim = parse_editor_command("/home/me/code/bin/nvim").expect("nvim");
        assert_eq!(vim.executable, "/home/me/code/bin/nvim");
        assert_eq!(vim.args, vec!["-i", "NONE"]);
        assert!(vim.is_terminal);
        assert_eq!(vim.display_name, "nvim");

        let nano = parse_editor_command("/home/vi/bin/nano").expect("nano");
        assert_eq!(nano.args, Vec::<String>::new());
        assert_eq!(nano.display_name, "nano");

        let code = parse_editor_command("code -w").expect("code");
        assert_eq!(code.args, vec!["-w"]);
        assert!(!code.is_terminal);

        let sublime = parse_editor_command("subl").expect("subl");
        assert_eq!(sublime.args, vec!["-w"]);

        let notepad = parse_editor_command("notepad").expect("notepad");
        assert_eq!(notepad.args, Vec::<String>::new());
        assert!(notepad.is_terminal);
    }

    #[test]
    fn strips_windows_style_extensions_from_display_name() {
        assert_eq!(command_basename("C:\\Tools\\Code.CMD"), "code");
        assert_eq!(command_basename("/usr/bin/vim.exe"), "vim");
        assert_eq!(command_basename("vi"), "vi");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editor_round_trip_trims_single_trailing_newline() {
        let editor = ResolvedEditor {
            executable: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                "printf 'edited\\r\\nsecond\\r\\n\\n' > \"$1\"".to_string(),
                "sh".to_string(),
            ],
            is_terminal: false,
            display_name: "sh".to_string(),
        };
        let result = edit_with_editor(&editor, "draft").await.expect("edited");
        assert_eq!(result, "edited\nsecond\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editor_failure_surfaces_error_and_leaves_draft_unchanged() {
        let editor = ResolvedEditor {
            executable: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), "exit 7".to_string(), "sh".to_string()],
            is_terminal: false,
            display_name: "failing-editor".to_string(),
        };
        let error = edit_with_editor(&editor, "draft")
            .await
            .expect_err("editor should fail");
        assert!(matches!(error, EditorError::Exited(_)));
        assert!(error.to_string().contains("failing-editor"));
    }
}
