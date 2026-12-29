//! TUI application state, key handling, and approval queue.

use std::collections::VecDeque;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use qwen_engine::EngineEvent;
use qwen_permissions::{PermissionDecision, PermissionRequest, Risk};
use qwen_types::PermissionMode;
use qwen_types::terminal::sanitize_terminal_text;
use ratatui::style::Color;

use crate::approval::{ApprovalPrompt, ApprovalResponse};
use crate::composer::{Composer, SlashCommand, filter_commands};
use crate::feed::{FeedEntry, ToolEntry, ToolResultEntry};
use crate::theme::{Palette, ThemeKind};

/// Terminal-independent TUI configuration.
#[derive(Debug, Clone)]
pub struct TuiOptions {
    /// Active model name.
    pub model: String,
    /// CLI version shown in the welcome header.
    pub version: String,
    /// Workspace directory.
    pub workspace: PathBuf,
    /// Built-in theme selection.
    pub theme: ThemeKind,
    /// Hide the startup banner.
    pub hide_banner: bool,
    /// Whether the workspace is trusted for permission-mode cycling.
    pub trusted: bool,
    /// Initial permission mode.
    pub permission_mode: PermissionMode,
    /// Whether bypass/YOLO mode is disabled by security settings.
    pub yolo_disabled: bool,
    /// Approximate tokens used in the context window.
    pub context_used: u64,
    /// Context window size, or zero to hide the context bar.
    pub context_window: u64,
    /// Session lines added.
    pub lines_added: u64,
    /// Session lines removed.
    pub lines_removed: u64,
}

impl TuiOptions {
    /// Creates options with safe defaults for a model and workspace.
    pub fn new(model: impl Into<String>, workspace: PathBuf) -> Self {
        Self {
            model: model.into(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            workspace,
            theme: ThemeKind::QwenDark,
            hide_banner: false,
            trusted: true,
            permission_mode: PermissionMode::Default,
            yolo_disabled: false,
            context_used: 0,
            context_window: 128_000,
            lines_added: 0,
            lines_removed: 0,
        }
    }
}

/// Actions requested by the UI for the event loop to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    /// No external action needed.
    None,
    /// Run a model turn for the prompt.
    Submit(String),
    /// Clear persisted conversation messages.
    ClearConversation,
    /// Apply a permission mode change to the engine.
    SetPermissionMode(PermissionMode),
    /// Cancel the active turn.
    CancelTurn,
    /// Open the composer draft in the configured external editor.
    OpenExternalEditor,
    /// Exit the application.
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalOption {
    pub label: &'static str,
    pub scope: &'static str,
    pub sublabel: &'static str,
}

pub const APPROVAL_OPTIONS: [ApprovalOption; 4] = [
    ApprovalOption {
        label: "Allow once",
        scope: "",
        sublabel: "Approve this action for the current request only.",
    },
    ApprovalOption {
        label: "Allow for this session",
        scope: "session",
        sublabel: "Approve this tool without asking for the rest of the session.",
    },
    ApprovalOption {
        label: "Reject and type something",
        scope: "",
        sublabel: "Deny and send feedback to the model.",
    },
    ApprovalOption {
        label: "No",
        scope: "",
        sublabel: "Deny this action without feedback.",
    },
];

pub struct App {
    pub palette: Palette,
    pub theme_kind: ThemeKind,
    pub version: String,
    pub model: String,
    pub workspace: PathBuf,
    pub hide_banner: bool,
    pub trusted: bool,
    pub yolo_disabled: bool,
    pub permission_mode: PermissionMode,
    pub composer: Composer,
    pub feed: Vec<FeedEntry>,
    pub suggestions: Vec<&'static SlashCommand>,
    pub suggestion_index: usize,
    pub suggestion_navigated: bool,
    pub approval_queue: VecDeque<ApprovalPrompt>,
    pub approval_index: usize,
    pub approval_feedback: bool,
    pub feedback_text: Composer,
    pub help_open: bool,
    pub running: bool,
    pub spinner_tick: u64,
    pub scroll_offset: usize,
    pub page_height: usize,
    pub context_used: u64,
    pub context_window: u64,
    pub lines_added: u64,
    pub lines_removed: u64,
    pub should_quit: bool,
}

impl App {
    /// Creates the application state from options.
    pub fn new(options: TuiOptions) -> Self {
        Self {
            palette: Palette::for_kind(options.theme),
            theme_kind: options.theme,
            version: options.version,
            model: options.model,
            workspace: options.workspace,
            hide_banner: options.hide_banner,
            trusted: options.trusted,
            yolo_disabled: options.yolo_disabled,
            permission_mode: options.permission_mode,
            composer: Composer::new(),
            feed: Vec::new(),
            suggestions: Vec::new(),
            suggestion_index: 0,
            suggestion_navigated: false,
            approval_queue: VecDeque::new(),
            approval_index: 0,
            approval_feedback: false,
            feedback_text: Composer::new(),
            help_open: false,
            running: false,
            spinner_tick: 0,
            scroll_offset: 0,
            page_height: 10,
            context_used: options.context_used,
            context_window: options.context_window,
            lines_added: options.lines_added,
            lines_removed: options.lines_removed,
            should_quit: false,
        }
    }

    /// Updates the active permission mode after the engine accepted it.
    pub const fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
    }

    /// Advances the spinner animation.
    pub const fn tick(&mut self) {
        self.spinner_tick = self.spinner_tick.wrapping_add(1);
    }

    /// Records a completed turn and updates context usage.
    pub const fn finish_turn(&mut self, outcome: &qwen_engine::TurnOutcome) {
        self.running = false;
        let used = outcome
            .usage
            .prompt_tokens
            .saturating_add(outcome.usage.completion_tokens);
        if used > 0 {
            self.context_used = used;
        }
        self.scroll_offset = 0;
    }

    /// Appends an informational notice to the transcript.
    pub fn push_info(&mut self, message: impl AsRef<str>) {
        self.feed
            .push(FeedEntry::Info(sanitize_terminal_text(message.as_ref())));
        self.scroll_offset = 0;
    }

    /// Appends an error notice to the transcript.
    pub fn push_error(&mut self, message: impl AsRef<str>) {
        self.feed
            .push(FeedEntry::Error(sanitize_terminal_text(message.as_ref())));
        self.scroll_offset = 0;
    }

    /// Records a failed turn.
    pub fn fail_turn(&mut self, message: &str) {
        self.running = false;
        self.feed
            .push(FeedEntry::Error(sanitize_terminal_text(message)));
        self.scroll_offset = 0;
    }

    /// Records a user-cancelled turn and drops pending approvals fail-closed.
    pub fn cancel_turn(&mut self) {
        self.running = false;
        self.approval_queue.clear();
        self.approval_feedback = false;
        self.feedback_text.clear();
        self.feed
            .push(FeedEntry::Info("Request cancelled.".to_string()));
        self.scroll_offset = 0;
    }

    /// Clears transcript and context state after `/clear`.
    pub fn conversation_cleared(&mut self) {
        self.feed.clear();
        self.scroll_offset = 0;
        self.context_used = 0;
        self.suggestions.clear();
        self.feed
            .push(FeedEntry::Info("Conversation history cleared.".to_string()));
    }

    /// Queues a permission prompt and closes any help overlay.
    pub fn push_approval(&mut self, prompt: ApprovalPrompt) {
        self.help_open = false;
        if self.approval_queue.is_empty() {
            self.approval_index = 0;
            self.approval_feedback = false;
            self.feedback_text.clear();
        }
        self.approval_queue.push_back(prompt);
    }

    /// Returns the currently displayed approval request.
    pub fn active_approval(&self) -> Option<&PermissionRequest> {
        self.approval_queue.front().map(ApprovalPrompt::request)
    }

    /// Handles an engine event produced during a turn.
    pub fn handle_engine_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::Delta(delta) => {
                if let Some(FeedEntry::Assistant(text)) = self.feed.last_mut() {
                    text.push_str(&delta);
                } else {
                    self.feed.push(FeedEntry::Assistant(delta));
                }
            }
            EngineEvent::ToolCall {
                id,
                name,
                arguments,
            } => {
                self.feed.push(FeedEntry::tool(id, name, arguments));
            }
            EngineEvent::ToolResult {
                id,
                name,
                content,
                is_error,
            } => {
                let result = ToolResultEntry { content, is_error };
                if let Some(FeedEntry::Tool(tool)) = self
                    .feed
                    .iter_mut()
                    .rev()
                    .find(|entry| matches!(entry, FeedEntry::Tool(tool) if tool.id == id))
                {
                    tool.result = Some(result);
                } else {
                    self.feed.push(FeedEntry::Tool(ToolEntry {
                        id,
                        name,
                        arguments: String::new(),
                        result: Some(result),
                    }));
                }
            }
            EngineEvent::Warning(warning) => {
                self.feed
                    .push(FeedEntry::Warning(sanitize_terminal_text(&warning)));
            }
        }
    }

    /// Handles pasted text.
    pub fn handle_paste(&mut self, text: &str) {
        if !self.approval_queue.is_empty() || self.help_open || self.running {
            return;
        }
        let clean = sanitize_terminal_text(text);
        self.composer.insert_text(&clean);
        self.update_suggestions();
    }

    /// Replaces the composer with sanitized text returned by an external editor.
    pub fn handle_external_editor_result(&mut self, text: &str) {
        let clean = sanitize_terminal_text(text);
        self.composer.clear();
        self.composer.insert_text(&clean);
        self.update_suggestions();
    }

    /// Processes a key event and returns the follow-up action.
    pub fn handle_key(&mut self, key: KeyEvent) -> AppAction {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return AppAction::Quit;
        }
        if !self.approval_queue.is_empty() {
            return self.handle_approval_key(key);
        }
        if self.help_open {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                self.help_open = false;
            }
            return AppAction::None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('l') => {
                    self.feed.clear();
                    self.scroll_offset = 0;
                    return AppAction::None;
                }
                KeyCode::Char('x') => return AppAction::OpenExternalEditor,
                KeyCode::Char('y') => return self.toggle_yolo(),
                KeyCode::Char('p') => {
                    self.select_suggestion_previous();
                    return AppAction::None;
                }
                KeyCode::Char('n') => {
                    self.select_suggestion_next();
                    return AppAction::None;
                }
                _ => {}
            }
        }

        if key.code == KeyCode::BackTab {
            return self.cycle_permission_mode();
        }

        match key.code {
            KeyCode::PageUp => {
                self.scroll_offset = self.scroll_offset.saturating_add(self.page_height.max(1));
                return AppAction::None;
            }
            KeyCode::PageDown => {
                self.scroll_offset = self.scroll_offset.saturating_sub(self.page_height.max(1));
                return AppAction::None;
            }
            KeyCode::Esc => {
                if !self.suggestions.is_empty() {
                    self.suggestions.clear();
                    return AppAction::None;
                }
                if self.running {
                    return AppAction::CancelTurn;
                }
                if !self.composer.is_empty() {
                    self.composer.clear();
                }
                return AppAction::None;
            }
            _ => {}
        }

        if !self.suggestions.is_empty() {
            match key.code {
                KeyCode::Up => {
                    self.select_suggestion_previous();
                    return AppAction::None;
                }
                KeyCode::Down => {
                    self.select_suggestion_next();
                    return AppAction::None;
                }
                KeyCode::Tab => {
                    self.accept_suggestion();
                    return AppAction::None;
                }
                KeyCode::Enter
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT)
                        && !key.modifiers.contains(KeyModifiers::SHIFT) =>
                {
                    let exact = self
                        .selected_suggestion()
                        .is_some_and(|command| command.name == self.composer.text());
                    if exact {
                        return self.submit_composer();
                    }
                    self.accept_suggestion();
                    return AppAction::None;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::Enter => {
                if key.modifiers.contains(KeyModifiers::SHIFT)
                    || key.modifiers.contains(KeyModifiers::ALT)
                    || key.modifiers.contains(KeyModifiers::CONTROL)
                {
                    self.composer.newline();
                    self.update_suggestions();
                    return AppAction::None;
                }
                if self.running {
                    return AppAction::None;
                }
                return self.submit_composer();
            }
            KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.composer.newline();
                self.update_suggestions();
                return AppAction::None;
            }
            KeyCode::Char(ch) => {
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT)
                {
                    self.composer.insert_char(ch);
                    self.update_suggestions();
                }
                return AppAction::None;
            }
            KeyCode::Backspace => {
                self.composer.backspace();
                self.update_suggestions();
                return AppAction::None;
            }
            KeyCode::Delete => {
                self.composer.delete();
                self.update_suggestions();
                return AppAction::None;
            }
            KeyCode::Left => {
                self.composer.move_left();
                return AppAction::None;
            }
            KeyCode::Right => {
                self.composer.move_right();
                return AppAction::None;
            }
            KeyCode::Home => {
                self.composer.home();
                return AppAction::None;
            }
            KeyCode::End => {
                self.composer.end();
                return AppAction::None;
            }
            KeyCode::Up => {
                if !self.composer.move_up() && self.composer.history_previous() {
                    self.suggestions.clear();
                }
                return AppAction::None;
            }
            KeyCode::Down => {
                if !self.composer.move_down() && self.composer.history_next() {
                    self.suggestions.clear();
                }
                return AppAction::None;
            }
            _ => {}
        }
        AppAction::None
    }

    fn submit_composer(&mut self) -> AppAction {
        let raw = self.composer.text();
        let prompt = raw.trim().to_string();
        if prompt.is_empty() {
            return AppAction::None;
        }
        if prompt.starts_with('/') && !prompt.contains('\n') {
            return self.handle_slash_command(&prompt);
        }
        if self.running {
            return AppAction::None;
        }
        self.composer.push_history(&prompt);
        self.composer.clear();
        self.suggestions.clear();
        self.suggestion_navigated = false;
        self.feed.push(FeedEntry::User(prompt.clone()));
        self.scroll_offset = 0;
        self.running = true;
        AppAction::Submit(prompt)
    }

    fn handle_slash_command(&mut self, prompt: &str) -> AppAction {
        let mut parts = prompt.split_whitespace();
        let command = parts.next().unwrap_or_default();
        let argument = parts.next();
        match command {
            "/help" => {
                self.composer.clear();
                self.suggestions.clear();
                self.help_open = true;
                AppAction::None
            }
            "/clear" => {
                self.composer.clear();
                self.suggestions.clear();
                AppAction::ClearConversation
            }
            "/quit" | "/exit" => {
                self.composer.clear();
                self.should_quit = true;
                AppAction::Quit
            }
            "/theme" => {
                self.composer.clear();
                self.suggestions.clear();
                let next = match argument.map(str::to_ascii_lowercase).as_deref() {
                    Some("dark" | "qwen-dark") => ThemeKind::QwenDark,
                    Some("light" | "qwen-light") => ThemeKind::QwenLight,
                    Some(other) => {
                        self.feed.push(FeedEntry::Error(format!(
                            "Unknown theme '{}'. Use /theme, /theme dark, or /theme light.",
                            sanitize_terminal_text(other)
                        )));
                        return AppAction::None;
                    }
                    None => self.theme_kind.toggled(),
                };
                self.theme_kind = next;
                self.palette = Palette::for_kind(next);
                self.feed.push(FeedEntry::Info(format!(
                    "Theme switched to {}.",
                    next.name()
                )));
                AppAction::None
            }
            _ => {
                self.composer.clear();
                self.suggestions.clear();
                self.feed.push(FeedEntry::Error(format!(
                    "Unknown command '{}'. Type /help for available commands.",
                    sanitize_terminal_text(&crate::text::truncate_text(command, 40))
                )));
                AppAction::None
            }
        }
    }

    fn update_suggestions(&mut self) {
        if self.running || self.composer.text().contains('\n') {
            self.suggestions.clear();
            self.suggestion_index = 0;
            self.suggestion_navigated = false;
            return;
        }
        let text = self.composer.text();
        self.suggestions = filter_commands(&text);
        self.suggestion_index = 0;
        self.suggestion_navigated = false;
    }

    fn selected_suggestion(&self) -> Option<&'static SlashCommand> {
        self.suggestions.get(self.suggestion_index).copied()
    }

    const fn select_suggestion_previous(&mut self) {
        if self.suggestions.is_empty() {
            return;
        }
        self.suggestion_index = if self.suggestion_index == 0 {
            self.suggestions.len() - 1
        } else {
            self.suggestion_index - 1
        };
        self.suggestion_navigated = true;
    }

    const fn select_suggestion_next(&mut self) {
        if self.suggestions.is_empty() {
            return;
        }
        self.suggestion_index = (self.suggestion_index + 1) % self.suggestions.len();
        self.suggestion_navigated = true;
    }

    fn accept_suggestion(&mut self) {
        let Some(command) = self.selected_suggestion() else {
            return;
        };
        self.composer.set_text(command.name);
        self.suggestions.clear();
        self.suggestion_index = 0;
        self.suggestion_navigated = false;
    }

    fn cycle_permission_mode(&mut self) -> AppAction {
        if !self.trusted {
            self.feed.push(FeedEntry::Info(
                "Trust the project folder to change modes".to_string(),
            ));
            return AppAction::None;
        }
        let next = next_permission_mode(self.permission_mode, self.yolo_disabled);
        AppAction::SetPermissionMode(next)
    }

    fn toggle_yolo(&mut self) -> AppAction {
        if !self.trusted {
            self.feed.push(FeedEntry::Info(
                "Trust the project folder to change modes".to_string(),
            ));
            return AppAction::None;
        }
        if self.permission_mode == PermissionMode::BypassPermissions {
            return AppAction::SetPermissionMode(PermissionMode::Default);
        }
        if self.yolo_disabled {
            self.feed.push(FeedEntry::Error(
                "YOLO mode is disabled by security.disableYoloMode.".to_string(),
            ));
            return AppAction::None;
        }
        AppAction::SetPermissionMode(PermissionMode::BypassPermissions)
    }

    fn handle_approval_key(&mut self, key: KeyEvent) -> AppAction {
        if self.approval_feedback {
            match key.code {
                KeyCode::Esc => {
                    self.approval_feedback = false;
                    self.feedback_text.clear();
                }
                KeyCode::Enter => {
                    let feedback = self.feedback_text.text().trim().to_string();
                    let reason = if feedback.is_empty() {
                        "user denied the action".to_string()
                    } else {
                        format!(
                            "user rejected the action with feedback: {}",
                            sanitize_terminal_text(&crate::text::truncate_text(&feedback, 2000))
                        )
                    };
                    self.answer_active_approval(PermissionDecision::deny(reason), false);
                }
                KeyCode::Char(ch)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    self.feedback_text.insert_char(ch);
                }
                KeyCode::Backspace => self.feedback_text.backspace(),
                KeyCode::Left => self.feedback_text.move_left(),
                KeyCode::Right => self.feedback_text.move_right(),
                _ => {}
            }
            return AppAction::None;
        }

        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.approval_index = if self.approval_index == 0 {
                    APPROVAL_OPTIONS.len() - 1
                } else {
                    self.approval_index - 1
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.approval_index = (self.approval_index + 1) % APPROVAL_OPTIONS.len();
            }
            KeyCode::Char('1') => self.activate_approval_option(0),
            KeyCode::Char('2') => self.activate_approval_option(1),
            KeyCode::Char('3') => self.activate_approval_option(2),
            KeyCode::Char('4') => self.activate_approval_option(3),
            KeyCode::Enter => self.activate_approval_option(self.approval_index),
            KeyCode::Esc => {
                self.approval_index = 3;
                self.activate_approval_option(3);
            }
            _ => {}
        }
        AppAction::None
    }

    fn activate_approval_option(&mut self, index: usize) {
        match index {
            0 => self.answer_active_approval(PermissionDecision::Allow, false),
            1 => self.answer_active_approval(PermissionDecision::Allow, true),
            2 => {
                self.approval_index = 2;
                self.approval_feedback = true;
                self.feedback_text.clear();
            }
            _ => self
                .answer_active_approval(PermissionDecision::deny("user denied the action"), false),
        }
    }

    fn answer_active_approval(&mut self, decision: PermissionDecision, remember: bool) {
        if let Some(mut prompt) = self.approval_queue.pop_front() {
            let request = prompt.request().clone();
            let tool = sanitize_terminal_text(&request.tool);
            let responded = prompt.respond(ApprovalResponse {
                decision: decision.clone(),
                remember_tool: remember,
            });
            if responded {
                let label = if decision.is_allowed() {
                    if remember {
                        format!("Allowed {tool} for this session.")
                    } else {
                        format!("Allowed {tool} once.")
                    }
                } else {
                    format!("Denied {tool}.")
                };
                self.feed.push(FeedEntry::Info(label));
            }
        }
        self.approval_index = 0;
        self.approval_feedback = false;
        self.feedback_text.clear();
    }

    /// Returns a human-readable description for the permission mode.
    pub const fn permission_display(mode: PermissionMode) -> (&'static str, &'static str, Color) {
        match mode {
            PermissionMode::Default => ("", "Default", Color::Rgb(0xA0, 0xA0, 0xA0)),
            PermissionMode::AcceptEdits => ("", "Accept Edits", Color::Rgb(0xC0, 0x84, 0xFC)),
            PermissionMode::Auto => ("⏵⏵", "Auto Mode", Color::Rgb(0xFB, 0xBF, 0x24)),
            PermissionMode::DontAsk => ("⏵⏵", "Don't Ask", Color::Rgb(0xF9, 0x73, 0x16)),
            PermissionMode::BypassPermissions => ("⏵⏵", "YOLO", Color::Rgb(0xEF, 0x44, 0x44)),
            PermissionMode::Plan => ("", "Plan", Color::Rgb(0x2D, 0xD4, 0xBF)),
        }
    }
}

/// Returns the next mode in the Shift+Tab cycle.
pub const fn next_permission_mode(mode: PermissionMode, yolo_disabled: bool) -> PermissionMode {
    match mode {
        PermissionMode::DontAsk => PermissionMode::Default,
        PermissionMode::Default => PermissionMode::AcceptEdits,
        PermissionMode::AcceptEdits => {
            if yolo_disabled {
                PermissionMode::Auto
            } else {
                PermissionMode::BypassPermissions
            }
        }
        PermissionMode::BypassPermissions => PermissionMode::Auto,
        PermissionMode::Auto => PermissionMode::DontAsk,
        PermissionMode::Plan => PermissionMode::Default,
    }
}

/// Description of the risk used in the approval dialog.
pub const fn risk_label(risk: Risk) -> &'static str {
    match risk {
        Risk::ReadOnly => "Read-only",
        Risk::Mutating => "Mutating",
        Risk::Execute => "Execute",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventKind;
    use qwen_engine::TurnOutcome;
    use qwen_permissions::{ApprovalHandler, PermissionRequest};
    use qwen_types::Usage;
    use tempfile::tempdir;

    use crate::approval::approval_channel;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn app() -> App {
        App::new(TuiOptions::new("qwen-plus", PathBuf::from("/work")))
    }

    async fn make_prompt(tool: &str) -> (ApprovalPrompt, ApprovalReceiverHandle) {
        let (approver, mut receiver) = approval_channel(1);
        let request = PermissionRequest {
            tool: tool.to_string(),
            risk: Risk::Mutating,
            action: "write file".to_string(),
            target: None,
        };
        let handle = tokio::spawn(async move { approver.approve(&request).await });
        let prompt = receiver.recv().await.expect("prompt should be queued");
        (prompt, ApprovalReceiverHandle { handle })
    }

    struct ApprovalReceiverHandle {
        handle: tokio::task::JoinHandle<PermissionDecision>,
    }

    #[test]
    fn permission_cycle_matches_reference_order() {
        assert_eq!(
            next_permission_mode(PermissionMode::DontAsk, false),
            PermissionMode::Default
        );
        assert_eq!(
            next_permission_mode(PermissionMode::Default, false),
            PermissionMode::AcceptEdits
        );
        assert_eq!(
            next_permission_mode(PermissionMode::AcceptEdits, false),
            PermissionMode::BypassPermissions
        );
        assert_eq!(
            next_permission_mode(PermissionMode::AcceptEdits, true),
            PermissionMode::Auto
        );
        assert_eq!(
            next_permission_mode(PermissionMode::BypassPermissions, false),
            PermissionMode::Auto
        );
        assert_eq!(
            next_permission_mode(PermissionMode::Auto, false),
            PermissionMode::DontAsk
        );
    }

    #[test]
    fn composer_typing_and_suggestions_work() {
        let mut app = app();
        for ch in "/he".chars() {
            app.handle_key(key(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(app.composer.text(), "/he");
        assert_eq!(app.suggestions.len(), 1);
        let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(action, AppAction::None);
        assert_eq!(app.composer.text(), "/help");
        assert_eq!(app.suggestions.len(), 0);
    }

    #[test]
    fn slash_commands_produce_actions() {
        let mut app = app();
        app.composer.set_text("/clear");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
            AppAction::ClearConversation
        );
        app.composer.set_text("/theme light");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
            AppAction::None
        );
        assert_eq!(app.theme_kind, ThemeKind::QwenLight);
        app.composer.set_text("/quit");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
            AppAction::Quit
        );
        assert!(app.should_quit);
    }

    #[test]
    fn ctrl_x_requests_external_editor_and_result_is_sanitized() {
        let mut app = app();
        app.composer.set_text("draft");
        assert_eq!(
            app.handle_key(key(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            AppAction::OpenExternalEditor
        );
        app.handle_external_editor_result("first\nsecond\u{1b}[31m");
        assert_eq!(app.composer.text(), "first\nsecond");
        let suggestions = app.suggestions.len();
        app.handle_external_editor_result("/he");
        assert_eq!(suggestions, 0);
        assert_eq!(app.suggestions.len(), 1);
    }

    #[test]
    fn submits_prompt_and_appends_history() {
        let mut app = app();
        app.composer.set_text("hello");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
            AppAction::Submit("hello".to_string())
        );
        assert!(app.running);
        assert!(app.composer.is_empty());
        assert!(matches!(app.feed.last(), Some(FeedEntry::User(_))));
    }

    #[test]
    fn shift_tab_cycles_and_untrusted_is_blocked() {
        let mut app = app();
        assert_eq!(
            app.handle_key(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
            AppAction::SetPermissionMode(PermissionMode::AcceptEdits)
        );
        let mut untrusted = App::new(TuiOptions {
            trusted: false,
            ..TuiOptions::new("m", PathBuf::from("/w"))
        });
        assert_eq!(
            untrusted.handle_key(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
            AppAction::None
        );
    }

    #[test]
    fn toggles_yolo_respecting_disable_flag() {
        let mut app = app();
        assert_eq!(
            app.handle_key(key(KeyCode::Char('y'), KeyModifiers::CONTROL)),
            AppAction::SetPermissionMode(PermissionMode::BypassPermissions)
        );
        let mut disabled = App::new(TuiOptions {
            yolo_disabled: true,
            ..TuiOptions::new("m", PathBuf::from("/w"))
        });
        assert_eq!(
            disabled.handle_key(key(KeyCode::Char('y'), KeyModifiers::CONTROL)),
            AppAction::None
        );
    }

    #[test]
    fn engine_events_update_feed() {
        let mut app = app();
        app.handle_engine_event(EngineEvent::Delta("hello ".into()));
        app.handle_engine_event(EngineEvent::Delta("world".into()));
        app.handle_engine_event(EngineEvent::ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"a"}"#.into(),
        });
        app.handle_engine_event(EngineEvent::ToolResult {
            id: "1".into(),
            name: "read_file".into(),
            content: "content".into(),
            is_error: false,
        });
        assert!(matches!(
            app.feed.first(),
            Some(FeedEntry::Assistant(text)) if text == "hello world"
        ));
        assert!(matches!(
            app.feed.get(1),
            Some(FeedEntry::Tool(tool)) if tool.result.is_some()
        ));
    }

    #[tokio::test]
    async fn approval_dialog_allows_once_and_session() {
        let mut app = app();
        let (prompt, handle) = make_prompt("write_file").await;
        app.push_approval(prompt);
        assert_eq!(
            app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
            AppAction::None
        );
        assert!(handle.handle.await.expect("decision").is_allowed());
        assert!(app.approval_queue.is_empty());

        let (prompt, handle) = make_prompt("edit").await;
        app.push_approval(prompt);
        app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
        let decision = handle.handle.await.expect("decision");
        assert!(decision.is_allowed());
        assert!(app.approval_queue.is_empty());
    }

    #[tokio::test]
    async fn approval_dialog_denies_with_feedback() {
        let mut app = app();
        let (prompt, handle) = make_prompt("shell").await;
        app.push_approval(prompt);
        app.handle_key(key(KeyCode::Char('3'), KeyModifiers::NONE));
        assert!(app.approval_feedback);
        for ch in "use ls".chars() {
            app.handle_key(key(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
        let decision = handle.handle.await.expect("decision");
        match decision {
            PermissionDecision::Deny { reason } => assert!(reason.contains("use ls")),
            PermissionDecision::Allow => panic!("expected deny"),
        }
    }

    #[tokio::test]
    async fn dropping_dialog_fails_closed() {
        let mut app = app();
        let (prompt, handle) = make_prompt("shell").await;
        app.push_approval(prompt);
        app.should_quit = true;
        drop(app);
        assert!(!handle.handle.await.expect("decision").is_allowed());
    }

    #[test]
    fn finish_turn_updates_context_usage() {
        let mut app = app();
        app.running = true;
        let outcome = TurnOutcome {
            content: "ok".into(),
            num_turns: 1,
            usage: Usage {
                prompt_tokens: 100,
                completion_tokens: 50,
                total_tokens: 150,
            },
        };
        app.finish_turn(&outcome);
        assert!(!app.running);
        assert_eq!(app.context_used, 150);
    }

    #[test]
    fn unused_import_guard() {
        let _ = KeyEventKind::Press;
        let dir = tempdir().expect("tempdir");
        assert!(dir.path().exists());
    }
}
