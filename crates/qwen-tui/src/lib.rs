//! Interactive terminal UI with Qwen Code layout, escape-sanitized output,
//! multiline composer, slash suggestions, status line, and approval dialogs.
//!
//! All model/tool text is sanitized with `sanitize_terminal_text` before it is
//! rendered; styling is never derived from untrusted output. A line-oriented
//! REPL remains available for non-TTY environments and shared-stdin callers.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEventKind,
};
use futures_util::StreamExt;
use qwen_engine::{Engine, EngineError, EngineEvent, TurnOutcome};
use qwen_permissions::{ApprovalHandler, PermissionDecision, PermissionRequest};
use qwen_session::Session;
use qwen_types::terminal::{sanitize_terminal_text, truncate_chars};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

mod app;
pub mod approval;
mod branding;
mod composer;
mod editor;
mod feed;
mod markdown;
mod render;
mod status;
mod text;
pub mod theme;

pub use app::{AppAction, TuiOptions};
pub use approval::{
    ApprovalPrompt, ApprovalReceiver, ApprovalResponse, ChannelApprover, approval_channel,
};
pub use theme::ThemeKind;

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

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(io::stdout(), DisableBracketedPaste);
        let _ = ratatui::try_restore();
    }
}

enum TurnMessage {
    Event {
        id: u64,
        event: EngineEvent,
    },
    Finished {
        id: u64,
        result: Result<(TurnOutcome, Session), EngineError>,
    },
}

fn spawn_turn(
    engine: Arc<Engine>,
    session: &Session,
    prompt: String,
    id: u64,
    sender: mpsc::UnboundedSender<TurnMessage>,
) -> JoinHandle<()> {
    let mut turn_session = session.clone();
    tokio::spawn(async move {
        let event_sender = sender.clone();
        let result = {
            let mut emit = move |event: EngineEvent| {
                let _ = event_sender.send(TurnMessage::Event { id, event });
            };
            engine.run_turn(&mut turn_session, &prompt, &mut emit).await
        };
        let _ = sender.send(TurnMessage::Finished {
            id,
            result: result.map(|outcome| (outcome, turn_session)),
        });
    })
}

/// Runs the full-screen Ratatui interface until `/quit`, Ctrl+C, or closed input.
///
/// The function restores the terminal on every exit path, cancels any active
/// turn, and drops pending approval prompts so they fail closed.
pub async fn run_tui(
    engine: Arc<Engine>,
    session: &mut Session,
    options: TuiOptions,
    mut approval_rx: ApprovalReceiver,
) -> Result<(), TuiError> {
    let mut terminal = ratatui::try_init()?;
    let _guard = TerminalGuard;
    crossterm::execute!(io::stdout(), EnableBracketedPaste)?;

    let mut app = app::App::new(options);
    let (turn_tx, mut turn_rx) = mpsc::unbounded_channel::<TurnMessage>();
    let mut active: Option<(u64, JoinHandle<()>)> = None;
    let mut next_turn_id: u64 = 1;
    let mut approval_open = true;
    let mut events = EventStream::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(120));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    terminal.draw(|frame| render::render(frame, &mut app))?;
    loop {
        tokio::select! {
            maybe_event = events.next() => {
                match maybe_event {
                    Some(Ok(Event::Key(key))) if key.kind == KeyEventKind::Press => {
                        let action = app.handle_key(key);
                        match action {
                            AppAction::Submit(prompt) => {
                                if active.is_none() {
                                    let id = next_turn_id;
                                    next_turn_id = next_turn_id.wrapping_add(1);
                                    let handle = spawn_turn(
                                        Arc::clone(&engine),
                                        session,
                                        prompt,
                                        id,
                                        turn_tx.clone(),
                                    );
                                    active = Some((id, handle));
                                }
                            }
                            AppAction::ClearConversation => {
                                session.messages.clear();
                                session.usage = qwen_types::Usage::default();
                                if let Some((_, handle)) = active.take() {
                                    handle.abort();
                                }
                                app.conversation_cleared();
                            }
                            AppAction::SetPermissionMode(mode) => {
                                match engine.set_permission_mode(mode) {
                                    Ok(()) => {
                                        let actual = engine.permission_mode();
                                        app.set_permission_mode(actual);
                                        let (_, label, _) = app::App::permission_display(actual);
                                        app.push_info(format!("Permission mode: {label}"));
                                    }
                                    Err(error) => {
                                        app.push_error(format!(
                                            "Cannot change permission mode: {}",
                                            sanitize_terminal_text(&error.to_string())
                                        ));
                                    }
                                }
                            }
                            AppAction::CancelTurn => {
                                if let Some((_, handle)) = active.take() {
                                    handle.abort();
                                }
                                app.cancel_turn();
                            }
                            AppAction::OpenExternalEditor => {
                                match editor::edit_buffer(&app.composer.text()).await {
                                    Ok(text) => app.handle_external_editor_result(&text),
                                    Err(error) => app.push_error(format!(
                                        "External editor failed: {}",
                                        sanitize_terminal_text(&error.to_string())
                                    )),
                                }
                                terminal.clear()?;
                            }
                            AppAction::Quit => {
                                app.should_quit = true;
                            }
                            AppAction::None => {}
                        }
                    }
                    Some(Ok(Event::Paste(text))) => app.handle_paste(&text),
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                }
            }
            prompt = approval_rx.recv(), if approval_open => {
                match prompt {
                    Some(prompt) => app.push_approval(prompt),
                    None => approval_open = false,
                }
            }
            message = turn_rx.recv() => {
                if let Some(message) = message {
                    match message {
                        TurnMessage::Event { id, event } => {
                            if active.as_ref().is_some_and(|(active_id, _)| *active_id == id) {
                                app.handle_engine_event(event);
                            }
                        }
                        TurnMessage::Finished { id, result } => {
                            if active.as_ref().is_some_and(|(active_id, _)| *active_id == id) {
                                if let Some((_, handle)) = active.take() {
                                    handle.abort();
                                }
                                match result {
                                    Ok((outcome, updated)) => {
                                        *session = updated;
                                        app.finish_turn(&outcome);
                                    }
                                    Err(error) => {
                                        app.fail_turn(&error.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ = ticker.tick() => {
                if app.running {
                    app.tick();
                }
            }
        }
        if app.should_quit {
            break;
        }
        terminal.draw(|frame| render::render(frame, &mut app))?;
    }

    if let Some((_, handle)) = active.take() {
        handle.abort();
    }
    Ok(())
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

    #[test]
    fn tui_options_defaults() {
        let options = TuiOptions::new("model", std::path::PathBuf::from("/tmp"));
        assert_eq!(options.model, "model");
        assert_eq!(options.theme, ThemeKind::QwenDark);
    }
}
