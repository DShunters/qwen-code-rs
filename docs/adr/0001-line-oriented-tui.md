# ADR 0001: Line-oriented interactive terminal UI

- Status: Superseded by ADR 0006 (rich Ratatui terminal UI)

## Context
The porting guide names `qwen-tui` as the interactive terminal UI crate and
allows "ratatui or equivalent". The TypeScript UI uses Ink/React with a rich
layout, dialogs, and keybindings. Reproducing that surface in one porting pass
would add a large rendering dependency tree and terminal state machine before
core agent behavior is verified.

## Decision
`qwen-tui` provides a line-oriented REPL (`qwen` with no prompt) that shares a
single buffered stdin between the REPL and the interactive approval handler.
All model/tool text is passed through `sanitize_terminal_text` before writing.
Only `/help`, `/clear`, `/quit` were added as minimal local commands; prompts,
approvals, and error rendering are functional. No ratatui dependency is
introduced in this milestone.

## Alternatives
- Port Ink layout with ratatui immediately: higher dependency and terminal-state
  risk, delays core parity.
- No interactive UI (headless only): unacceptable because approval UX and
  interactive chat are contractual user-facing surfaces.

## Security impact
Line-oriented output reduces escape-sequence attack surface because no
untrusted text controls cursor movement, styling, or layout. Approvals are
rendered on stderr and read explicitly (`y`/`yes` allow, everything else
denies), so model output cannot auto-approve.

## Parity impact
Keybindings, dialogs, themes, i18n rendering, statusline, and rich markdown
layout are not yet ported and are tracked in `docs/parity.md`. Headless,
JSON, stream-json, SDK, and ACP interfaces do not depend on this UI.

## Migration/cutover
When a ratatui frontend is added it must keep the shared-stdin invariant, keep
`ApprovalHandler` as the only authorization channel, and preserve the existing
escape-sanitization tests.
