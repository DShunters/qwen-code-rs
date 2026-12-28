//! Interactive terminal UI: a line-oriented REPL with escape-sanitized output
//! and an interactive approval handler.
//!
//! All model/tool text is sanitized with `sanitize_terminal_text` before it is
//! rendered; styling is never derived from untrusted output.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use qwen_engine::{Engine, EngineError, EngineEvent};
use qwen_permissions::{ApprovalHandler, PermissionDecision, PermissionRequest};
use qwen_session::Session;
use qwen_types::terminal::{sanitize_terminal_text, truncate_chars};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// Shared buffered stdin used by both the REPL and interactive approvals.
pub type SharedInput = Arc<tokio::sync::Mutex<BufReader<tokio::io::Stdin>>>;

/// Creates a shared stdin reader.
pub fn shared_stdin() -> SharedInput {
    Arc::new(tokio::sync::Mutex::new(BufReader::new(tokio::io::stdin())))
}

/// TUI errors.
#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    /// Engine failure.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// Terminal I/O failure.
    #[error("terminal I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Prompts the user on stderr and reads y/N from the shared stdin.
pub struct InteractiveApprover {
    input: SharedInput,
}

impl InteractiveApprover {
    /// Creates an approver reading answers from `input`.
    pub const fn new(input: SharedInput) -> Self {
        Self { input }
    }
}

#[async_trait]
impl ApprovalHandler for InteractiveApprover {
    async fn approve(&self, request: &PermissionRequest) -> PermissionDecision {
        let prompt = format!(
            "\nApprove tool '{}' ({})?\nAction: {}\n[y/N] ",
            truncate_chars(&request.tool, 64),
            match request.risk {
                qwen_permissions::Risk::ReadOnly => "read-only",
                qwen_permissions::Risk::Mutating => "mutating",
                qwen_permissions::Risk::Execute => "execute",
            },
            truncate_chars(&request.action, 300)
        );
        {
            let mut err = tokio::io::stderr();
            if err.write_all(prompt.as_bytes()).await.is_err() {
                return PermissionDecision::deny("failed to write approval prompt");
            }
            let _ = err.flush().await;
        }
        let mut answer = String::new();
        let read = {
            let mut input = self.input.lock().await;
            input.read_line(&mut answer).await
        };
        let Ok(read) = read else {
            return PermissionDecision::deny("failed to read approval answer");
        };
        if read == 0 {
            return PermissionDecision::deny("input closed before approval");
        }
        let normalized = answer.trim().to_ascii_lowercase();
        if normalized == "y" || normalized == "yes" {
            PermissionDecision::Allow
        } else {
            PermissionDecision::deny("user denied the action")
        }
    }
}

/// Runs the interactive REPL until EOF or `/quit`.
pub async fn run_repl<W: AsyncWrite + Unpin>(
    engine: &Engine,
    session: &mut Session,
    input: SharedInput,
    output: &mut W,
    hide_banner: bool,
) -> Result<(), TuiError> {
    if !hide_banner {
        let banner = format!(
            "Qwen Code (Rust) — model: {}, cwd: {}\nType /help for commands, /quit to exit.\n",
            sanitize_terminal_text(&session.model),
            sanitize_terminal_text(&session.cwd.display().to_string())
        );
        output.write_all(banner.as_bytes()).await?;
        output.flush().await?;
    }
    loop {
        output.write_all(b"> ").await?;
        output.flush().await?;
        let mut line = String::new();
        let read = {
            let mut input = input.lock().await;
            input.read_line(&mut line).await?
        };
        if read == 0 {
            output.write_all(b"\n").await?;
            break;
        }
        let prompt = line.trim();
        if prompt.is_empty() {
            continue;
        }
        match prompt {
            "/quit" | "/exit" => break,
            "/help" => {
                output
                    .write_all(
                        b"Commands:\n  /help   show this help\n  /clear  clear conversation history\n  /quit   exit\n",
                    )
                    .await?;
                output.flush().await?;
                continue;
            }
            "/clear" => {
                session.messages.clear();
                output.write_all(b"Conversation history cleared.\n").await?;
                output.flush().await?;
                continue;
            }
            _ => {}
        }

        let mut events = Vec::new();
        let result = engine
            .run_turn(session, prompt, &mut |event| events.push(event))
            .await;
        for event in events {
            render_event(&mut *output, event).await?;
        }
        if let Err(error) = result {
            let message = format!("error: {}\n", sanitize_terminal_text(&error.to_string()));
            output.write_all(message.as_bytes()).await?;
        }
        output.write_all(b"\n").await?;
        output.flush().await?;
    }
    Ok(())
}

async fn render_event<W: AsyncWrite + Unpin>(
    output: &mut W,
    event: EngineEvent,
) -> Result<(), TuiError> {
    match event {
        EngineEvent::Delta(delta) => {
            output
                .write_all(sanitize_terminal_text(&delta).as_bytes())
                .await?;
        }
        EngineEvent::ToolCall {
            name, arguments, ..
        } => {
            let line = format!(
                "\n[tool] {} {}\n",
                sanitize_terminal_text(&truncate_chars(&name, 64)),
                sanitize_terminal_text(&truncate_chars(&arguments, 300))
            );
            output.write_all(line.as_bytes()).await?;
        }
        EngineEvent::ToolResult {
            name,
            content,
            is_error,
            ..
        } => {
            let status = if is_error { "error" } else { "ok" };
            let line = format!(
                "[tool:{} {}] {}\n",
                status,
                sanitize_terminal_text(&truncate_chars(&name, 64)),
                sanitize_terminal_text(&truncate_chars(&content, 4000))
            );
            output.write_all(line.as_bytes()).await?;
        }
        EngineEvent::Warning(warning) => {
            let line = format!(
                "[warning] {}\n",
                sanitize_terminal_text(&truncate_chars(&warning, 500))
            );
            output.write_all(line.as_bytes()).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn render_sanitizes_escape_sequences() {
        let mut out: Vec<u8> = Vec::new();
        render_event(
            &mut out,
            EngineEvent::Delta("\u{1b}[31mred\u{1b}[0m ok".to_string()),
        )
        .await
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains('\u{1b}'));
        assert!(text.contains("red"));
    }
}
