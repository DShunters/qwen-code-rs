# ADR 0006: Rich Ratatui terminal UI

- Status: Accepted (supersedes ADR 0001)
- Date: 2026-12-29
- Owners: qwen-tui, qwen-cli

## Context
ADR 0001 shipped a line-oriented REPL while core agent behavior was being
ported. The product requirement is to reproduce the upstream Qwen Code rich
interactive UI in the Rust port using only Rust. The TypeScript/Ink frontend
defines the welcome header, Qwen Dark/Light palettes, composer, slash
suggestions, transcript glyph grammar, permission indicator, status line,
help dialog, and tool-confirmation modal. A line-oriented UI is not equivalent
for interactive TTY users, but headless, stream-json, ACP, and shared-stdin
automation flows must keep working.

## Decision
Implement the interactive UI in `qwen-tui` with pure Rust crates:

- `ratatui 0.30.2` with only the `crossterm` backend feature enabled, plus
  `crossterm 0.29.0` (`events`, `event-stream`, `bracketed-paste`) and
  `futures-util` for the async key/paste event loop.
- Runtime TUI dependencies are limited to ratatui/crossterm/unicode-width and
  existing workspace crates; no Node/Ink or browser/webview fallback is used.
- `qwen-tui` exposes `run_tui(engine, session, options, approval_rx)` and keeps
  `run_repl` plus `InteractiveApprover` for non-TTY environments and callers
  that share buffered stdin.
- `qwen-cli` selects the rich TUI only when stdin and stdout are terminals.
  It creates `approval_channel` before `build_engine` and installs
  `ChannelApprover` as the `ApprovalHandler`, so tool approvals are routed to
  the modal asynchronously while the engine turn runs in a spawned task.
- The UI model (`App`) is terminal-independent: theme tokens, rich/plain text
  layout and wrapping, branding/logo/welcome card/tips, Markdown subset,
  multiline composer and history, feed entries/tool results, status segments,
  and approval queue are tested with ratatui `TestBackend`/`Buffer` snapshots
  and unit tests.
- Keys: Enter submits, Ctrl+J/Alt+Enter/Shift+Enter insert a newline,
  PageUp/PageDown scroll, Up/Down navigate suggestions or history, Tab accepts
  a suggestion, Esc cancels/closes, Ctrl+X opens the composer draft in the
  external editor, Shift+Tab cycles permission modes (trusted workspaces
  only), Ctrl+Y toggles YOLO when not disabled by
  `security.disableYoloMode`, Ctrl+L clears the screen, Ctrl+C quits.
- Slash commands in the rich UI: `/help`, `/clear`, `/theme [dark|light]`,
  `/quit`, `/exit`. Unknown commands fail visibly without executing anything.
- Approval modal options map to `PermissionDecision`/`ApprovalResponse`:
  allow once, allow for this session (remember tool name in the current
  approver session only), reject with feedback, or deny. Escape denies.
- A turn runs on a cloned `Session`; completed turns replace the active
  session and failed/cancelled turns drop the clone. Cancellation aborts the
  task, clears pending approval prompts, and leaves the previous session
  intact.

## Alternatives considered
- Keep the line-oriented REPL only: rejected; does not meet the UI requirement.
- Embed a Node/Electron/WebView frontend: rejected; requires non-Rust
  components and increases supply-chain/attack surface.
- Port Ink pixel-for-pixel via a custom terminal renderer without ratatui:
  rejected; ratatui is a maintained pure-Rust rendering library and supports
  deterministic backend tests.

## Security impact
- Every model/tool/error string is passed through `sanitize_terminal_text`
  before rendering or insertion into the composer. Styling and layout decisions
  use only trusted palette values; ANSI escapes, control characters, and bidi
  overrides from untrusted output cannot inject styles or cursor movement.
- Terminal initialization uses `try_init`/`try_restore` behind a drop guard;
  restoration runs on errors, cancellation, and normal quit. The line fallback
  remains escape-sanitized.
- Approval requests can only be answered through `ApprovalHandler`.
  `ChannelApprover` fails closed on a closed channel, dropped prompt, cancelled
  turn, or dropped receiver. Model output cannot approve tools. Session-scoped
  allow memory is per process and keyed by tool name only after explicit user
  selection. Bypass/YOLO remains rejected when `disable_yolo_mode` is set.
- Untrusted text is rendered via bounded buffers; `draw_text`/`draw_styled_line`
  clamp to the buffer area to avoid out-of-bounds writes on tiny terminals.
- Ctrl+X resolves `$VISUAL`/`$EDITOR` (then probes common editors) and splits
  the command into argv without invoking a shell. The draft is written to a
  private temporary directory, terminal editors suspend the alternate screen
  and raw mode only while running, the edited file is size-bounded and
  symlink-rejected, and the reloaded composer text is sanitized again before
  rendering. Editor failures are shown in the feed and leave the draft intact.
- Added crates (`ratatui`, `crossterm`, `futures-util`, `unicode-width`,
  runtime `tempfile`) are pinned in `Cargo.lock`, pass
  `cargo deny check`/`cargo audit`, and use no `unsafe` in this crate.

## Parity impact
Restores the interactive UI contract: Qwen Dark/Light semantic tokens, logo
and responsive welcome card/tips, transcript glyphs and tool result
connectors, 10-cell context bar and status segments, composer/suggestions,
permission indicator/cycling hints, help dialog content, and confirmation
modal labels. Non-TTY and headless output contracts are unchanged (TTY gating
in `qwen-cli`). Ctrl+X launches `$VISUAL`/`$EDITOR` with a private temp file
and sanitized reload; full upstream i18n remains deferred and is tracked in
`docs/parity.md`; all listed shortcuts are handled.

## Cutover and tests
- `crates/qwen-tui/src/render.rs` uses `TestBackend` tests for header widths,
  themes, feed sanitization, suggestions, composer multiline layout, status
  line, help, and approval dialogs.
- Additional unit tests cover palette tokens, wrapping/truncation, Markdown,
  composer editing/history, approval channel fail-closed behavior, status
  segment dropping, app key handling, and external-editor resolution,
  argv/wait-flag mapping, round-trip trimming, and failure handling.
- `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`,
  `cargo test --workspace --all-targets --locked`,
  `cargo test --workspace --doc --locked`, `cargo deny check`, and `cargo audit`
  remain CI gates. ADR 0001 is marked superseded.
