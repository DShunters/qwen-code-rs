# Rust port parity matrix

Status legend: **done** = implemented with tests or fail-closed validation;
**partial** = usable subset with an explicit ADR/fail-closed behavior;
**deferred** = not implemented, documented, and rejected or absent visibly.

TypeScript under `packages/*` remains the behavioral oracle. Rust keeps the
24-crate workspace layout and one-way dependencies from `AGENTS.md`.

| Area | Crate | Status | Notes / fail-closed behavior |
| --- | --- | --- | --- |
| Domain types, permissions enum, redaction, terminal sanitization | `qwen-types` | done | Escape/control/bidi sanitization; secret redaction on strings/JSON; private atomic file writes |
| OpenAI chat wire, SSE parser, stream-json, transcript | `qwen-protocol` | done | Bounded SSE line/event sizes; property test on arbitrary bytes |
| Settings merge/trust, providers, schema | `qwen-config` | partial | User/project/local merge, symlink rejection, trust gating; subset of full TS settings schema (unsupported fields ignored for forward compatibility) |
| Separate embeddings endpoint/model/key | `qwen-config`, `qwen-client` | done | `embeddingsBaseUrl`/`embeddingsModel`/`embeddingsApiKey` plus `QWEN_EMBEDDINGS_*` env fallbacks, same SSRF/TLS policy (ADR 0004) |
| OpenAI chat streaming client | `qwen-client` | done | rustls, no redirects, SSRF/DNS checks, timeouts, bounded bodies, retries before output only; only `openai` protocol (others rejected) |
| Auth storage | `qwen-auth` | partial | Private `auth.json` atomic store and env/inline resolution; OAuth/account flows deferred |
| Resources (skills/agents/output styles/context) | `qwen-resource` | done | Frontmatter parsing, trust gating, symlink-safe scanning, size limits, polling watcher |
| Permissions/approvals/audit | `qwen-permissions` | done | Default deny, modes/aliases, path confinement with symlink resolution, JSONL audit |
| Process execution | `qwen-sandbox` | partial | Env allowlist, argv/shell separation, timeout, output cap, process-group kill; kernel sandbox backends deferred with visible `doctor` report (ADR 0005) |
| Builtin file/shell tools | `qwen-tools` | done | read/write/edit/glob/grep/list/shell with permission checks, atomic writes, bounded reads |
| MCP | `qwen-mcp` | partial | Bounded stdio JSON-RPC client, schema sanitization, output size limits; SSE/HTTP/OAuth/elicitation rejected fail-closed (ADR 0002) |
| Hooks | `qwen-hooks` | partial | Command hooks with wildcard matching and timeouts; other hook types reported and ignored fail-closed |
| Skills runtime | `qwen-skills` | done | Visibility/allowlists/disabled filters, bounded catalog prompt, activation |
| Agents/plan state | `qwen-agents` | partial | Registry/override/attachments and basic plan state; teams/code-mode isolation/goals deferred |
| Plugins | `qwen-plugins` | partial | Manifest discovery/validation, trust gating, path escape checks; plugin execution lifecycle/builtin registry deferred |
| Engine loop/system prompt | `qwen-engine` | done | Streaming steering, tool loop with max turns, hooks/MCP/tool integration, context file loading; compression/routing/fallbacks deferred |
| Sessions | `qwen-session` | done | Private atomic JSON persistence, workspace project hashing, traversal checks, list/latest/delete |
| Memory | `qwen-memory` | partial | User/project JSON memory with redaction/trust gating and search/remove; insights deferred |
| Cron/tasks | `qwen-workflows` | partial | Persistent tasks, `@every` and standard 5-field cron parsing with exact next-run matching, Sunday alias, and Vixie OR day semantics; `qwen cron tick` external timer; background daemon/ownership/budgets/jitter and `cronToHuman` UI text deferred (ADR 0007, amending ADR 0003) |
| Telemetry/logging | `qwen-telemetry` | partial | Tracing init and redacted JSONL run/session logs; OTel/metrics export deferred |
| TUI | `qwen-tui` | done | Rich Ratatui Qwen UI (themes, logo/welcome/tips, feed glyphs/tools, composer/suggestions, status line, help, approval modal) with escape sanitization; Ctrl+X external editor (`$VISUAL`/`$EDITOR`/PATH probe, private temp file, no shell, sanitized reload); line REPL/shared-stdin fallback for non-TTY (ADR 0006); i18n deferred |
| Headless SDK | `qwen-sdk` | partial | text/json/stream-json outputs and stdout discipline; worker/IPC adapters and full TS stream-json schema snapshots deferred |
| CLI | `qwen-cli` | done | Core flags, trust/auth/config/sessions/memory/skills/agents/mcp/plugins/cron/doctor commands, ACP mode, headless/interactive dispatch |
| ACP | `qwen-acp` | partial | Line-framed JSON-RPC `initialize`, `session/new`, `session/load` (in-memory), `session/prompt`, `session/cancel`; persistence/loadSession=false |
| Testkit | `qwen-testkit` | done | Temp environments and loopback mock SSE provider (no internet calls) |
| Fuzzing | `fuzz/` | stub | cargo-fuzz targets for SSE, terminal sanitizer, frontmatter, settings JSON (excluded from workspace) |
| Container packaging | `Dockerfile`, `docker-compose.yml`, `deploy/helm/qwen-code` | done | Non-root, read-only rootfs, dropped capabilities, config-template seeding, configurable chat/embeddings endpoints and secret refs |

## Deferred items and fail-closed behavior

1. **Kernel sandboxing** (`qwen-sandbox`): not enforced; `sandbox_report()` and
   `qwen doctor` show enforced/unavailable controls. Requires ADR 0005 follow-up
   before release cutover.
2. **Remote MCP transports/OAuth/elicitation** (`qwen-mcp`): configs with `url`
   or `headers` fail with an explicit error; no network attempt.
3. **Non-command hooks** (`qwen-hooks`): diagnostic emitted, action ignored;
   command hooks run with timeout/output limits.
4. **Full TS settings schema equivalence**: Rust models the supported subset;
   unknown keys are accepted for forward compatibility. A schema diff test
   against `schemas/settings.schema.json` is deferred until remaining fields
   are modeled.
5. **OTel export, OAuth/account flows, plugin execution, code-mode isolation,
   compression/routing/fallbacks, cron background daemon/ownership/budgets/
   jitter and `cronToHuman` UI text, rich TUI i18n**: absent or partial as
   noted above; no silent success paths.
6. **TUI localization**: interface strings remain English; upstream locale
   catalogs are not ported yet. All listed TUI shortcuts, including Ctrl+X
   external editor launch, are implemented.

## Supplier/security checks

Workspace dependency policy lives in `deny.toml` (allowlisted permissive
licenses, no OpenSSL, crates.io only, wildcards denied). CI runs locked
format/clippy/test plus `cargo deny check` and `cargo audit`; duplicate
transitive `syn` 2/3 and target-specific `windows-link` versions are accepted
by policy and tracked for cleanup.
