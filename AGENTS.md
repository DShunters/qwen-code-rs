# Rust Port Guide — Qwen Code

This file is the operating contract for any engineer or AI agent working on the
Rust port of Qwen Code. Read it before touching `rust/`.

The TypeScript implementation in `packages/*` is the **behavioral oracle**.
The Rust workspace is the **target implementation**. Port behavior and
contracts — not TypeScript idioms, file structure, or incidental quirks.

---

## 1. Scope and Non-Negotiable Boundaries

### Goals

- Deliver a Rust implementation with behavioral parity for all user-facing and
  integration-facing contracts of Qwen Code.
- Improve security posture through memory safety, strict typing, fail-closed
  defaults, sandboxing, and a verified supply chain.
- Keep the Rust port maintainable as a Cargo workspace with explicit crate
  ownership and one-way dependencies.

### Non-goals during the port

- Redesigning product behavior, CLI flags, protocols, or configuration formats.
- Adding new features that are not required for parity or security hardening.
- Rewriting the TypeScript packages.
- Vendoring or copying third-party source code without license and security
  review.

### Behavioral parity contract

The following surfaces are compatibility contracts. Changes to them require an
ADR (see §9) and explicit user approval:

- CLI commands, flags, exit codes, and user-visible output modes.
- `schemas/settings.schema.json` and all settings parsing/merging/trust rules.
- On-disk layout under `~/.qwen` and project `.qwen` directories, including
  config overrides, `skills`, `agents`, `commands`, `output-styles`, `mcp`,
  `plugins`, logs, and sessions.
- Stream-JSON / NDJSON SDK protocol and headless (`-p`) output contracts.
- ACP, MCP (stdio/SSE/streamable HTTP, OAuth, elicitation), and hook protocols.
- Skill/agent/plugin frontmatter and discovery/priority rules.
- Transcript, provider wire format, tool-call, and token-usage schemas.
- Permission modes, workspace trust, home-directory protection, and approval
  UX semantics.
- Log file locations and redaction expectations.

Rules:

- **DO NOT** modify TypeScript packages to make the Rust port easier. If the
  TS code has a bug that blocks parity, make the smallest isolated fix, add a
  test, and call it out in the PR.
- **DO NOT** silently drop a feature, provider, platform, or error path. If a
  feature is intentionally deferred, mark it in the parity matrix and fail
  closed with an explicit error.
- **DO NOT** weaken a security control to achieve parity or pass a test. Record
  the gap, fail closed, and open an issue/ADR.

---

## 2. Workspace Layout and Dependency Direction

The Rust port lives in `rust/` as its own Cargo workspace. The TypeScript
packages remain buildable and untouched.

```text
rust/
  AGENTS.md                 # this file (keep current)
  Cargo.toml                # [workspace], resolver = "3", workspace lints/deps
  Cargo.lock                # committed; never ignored
  rust-toolchain.toml       # pinned stable toolchain + components
  rustfmt.toml
  clippy.toml
  deny.toml                 # cargo-deny policy
  supply-chain/             # cargo-vet config/imports, audit notes
  crates/
    qwen-types/             # shared domain types, IDs, errors, redaction
    qwen-protocol/          # wire/transcript/provider/stream-json schemas
    qwen-config/            # settings schema, parsing, merge/trust
    qwen-resource/          # file-backed resources + file watcher
    qwen-client/            # HTTP transport, SSE, provider clients, proxy
    qwen-auth/              # API keys, OAuth, token storage
    qwen-mcp/               # MCP client, auth, schema sanitization, tools
    qwen-permissions/       # permission modes, approval channel, confirmation
    qwen-sandbox/           # process/FS sandbox, PTY, platform modifiers
    qwen-tools/             # tool definitions, execution lifecycle, file tools
    qwen-agents/            # agent definitions, registry, teams, plan mode
    qwen-engine/            # conversation loop, prompts, context, compression
    qwen-session/           # sessions, thread manager, history, events
    qwen-memory/            # memory, insights
    qwen-skills/            # skill activation and runtime policy
    qwen-hooks/             # hook execution and diagnostics
    qwen-plugins/           # plugin loading, management, builtin plugins
    qwen-workflows/         # cron, tasks, goals, workflows
    qwen-telemetry/         # tracing, OTel, metrics, redaction
    qwen-tui/               # terminal UI (ratatui or equivalent)
    qwen-cli/               # binary entrypoint, startup, commands, framework
    qwen-sdk/               # headless, stream-json, worker/SDK adapters
    qwen-acp/               # Agent Client Protocol adapter
    qwen-testkit/           # test rigs, fixtures, mock servers (not shipped)
  fuzz/                     # cargo-fuzz targets
```

Dependency direction:

```text
qwen-types
  <- qwen-protocol, qwen-config, qwen-telemetry
  <- qwen-client, qwen-auth, qwen-permissions, qwen-sandbox, qwen-memory
  <- qwen-resource, qwen-mcp, qwen-tools, qwen-hooks, qwen-skills, qwen-plugins
  <- qwen-agents, qwen-engine, qwen-session, qwen-workflows
  <- qwen-cli, qwen-sdk, qwen-acp, qwen-tui
```

Rules:

- `qwen-types` has no dependency on any other `qwen-*` crate.
- Core crates MUST NOT depend on `qwen-cli`, `qwen-tui`, `qwen-sdk`, or
  `qwen-acp`.
- No cycles. If two crates need each other, extract the shared contract into
  `qwen-types` or `qwen-protocol`.
- Avoid a catch-all `utils` crate. Put a helper in the crate that owns the
  behavior; only promote it after at least two crates demonstrably need the same
  primitive.
- Product-specific assemblies belong in `qwen-cli`, not in core crates.
- Keep crate public APIs small and documented; use `pub(crate)` aggressively.

---

## 3. Module Card (TypeScript → Rust Mapping)

Update this table whenever modules move or ownership changes. A row maps a
TypeScript area to the Rust crate that owns its behavior.

| TypeScript source area | Rust crate | Responsibility and parity notes |
| --- | --- | --- |
| `packages/core/src/protocol/` | `qwen-protocol` | Wire messages, transcript entries, provider request/response conversion, SSE client primitives, usage conversion, schema validation. No I/O or UI. |
| `packages/core/src/model-request/`, `provider/`, `client/` | `qwen-client` | Custom/OpenAI-compatible/Qwen/Qoder/Anthropic transports, request builders, endpoint resolution, proxies, retries, streaming, cancellation. Keep auth material out of logs. |
| `packages/core/src/auth/`, `qwen/`, `qoder/` (account/API clients), `packages/cli/src/auth/` | `qwen-auth` (+ provider clients in `qwen-client`) | API-key/bearer resolution, OAuth flows, token storage/locking, account connection. UI presentation stays in `qwen-tui`/`qwen-cli`. |
| `packages/core/src/routing/`, `fallback/`, `availability/` | `qwen-engine` | Model routing, fallbacks, provider availability policy. |
| `packages/core/src/tools/`, `tool-executor/` | `qwen-tools` | Tool declarations, execution lifecycle, read/edit/write/glob/grep/bash/ask-user/task tools, result projection. Shell permission policy hooks into `qwen-permissions` and `qwen-sandbox`. |
| `packages/core/src/tools/bash-pty*`, `native-modifiers/`, `packages/cli/src/native-modifiers/` | `qwen-sandbox` | PTY/process execution, sandbox backends, resource limits, process-group cleanup, platform modifiers. |
| `packages/core/src/permissions/`, `tools/shell-permissions/`, `confirmation-*` | `qwen-permissions` | Permission modes (default/auto/plan/etc.), ask handlers, settings scopes, confirmation payloads, denial hooks. Default deny; model output never grants approval. |
| `packages/core/src/mcp/`, `packages/cli/src/mcp/` | `qwen-mcp` | MCP server config, stdio/SSE/HTTP clients, OAuth token storage, schema sanitization, tool discovery/invocation, output validation, elicitation. UI in `qwen-cli`/`qwen-tui`. |
| `packages/core/src/config/`, `config-service/`, `packages/resource/src/settings/`, `schemas/settings.schema.json` | `qwen-config` | Settings schema, precedence/merge, trust computation, atomic locked read-modify-write, environment/flag sources, schema generation checks. |
| `packages/resource/` (skills/agents/output-style loaders, `file-watcher/`, scope resources) | `qwen-resource` | File-backed resource discovery/parse/snapshot/refresh, user/project scope rules, trust and home-dir protection, symlink-safe watching, debounce. No session authorization. |
| `packages/core/src/skills/` | `qwen-skills` | Skill runtime policy: activation, visibility, allowlists, model exposure, JIT discovery rules. Candidate loading stays in `qwen-resource`. |
| `packages/core/src/hooks/` | `qwen-hooks` | Hook configuration, matching, execution, timeouts, diagnostics, config-change hook interface. |
| `packages/core/src/plugins/`, `builtin-plugins/`, `packages/cli/src/app-plugins/` | `qwen-plugins` | Plugin manifests, discovery/validation, activation, lifecycle, trust boundaries, builtin plugin registry. |
| `packages/core/src/agents/`, `plan/`, `goal/`, `codemode/`, `attachments/`, `packages/cli/src/thread-manager/` agent UX | `qwen-agents` | Agent definitions/registry/teams, plan mode, goals, code-mode isolation, attachments. Session hosting remains `qwen-session`. |
| `packages/core/src/engine/`, `core/`, `context/`, `prompts/`, `input/`, `compression-v2/`, `judgment/`, `commands/`, `bootstrap/`, `startup/` | `qwen-engine` | Conversation loop, context management, prompt construction, input handling, compression, model requests. Must not perform UI I/O. |
| `packages/core/src/sessions/`, `thread-manager/`, `services/`, `file-history/`, `event-bus/`, `statusline/` | `qwen-session` | Session state and persistence, thread manager, file history/checkpoints, events, services, statusline data. |
| `packages/core/src/memory/`, `insights/` | `qwen-memory` | Memory storage/retrieval and insights. Enforce path/size limits and secret redaction. |
| `packages/core/src/cron/`, `tasks/`, `workflows/` | `qwen-workflows` | Cron scheduling, background tasks, workflow runtime, disk output limits. |
| `packages/core/src/messaging/`, `host-action/` | `qwen-session` / `qwen-protocol` | Peer messaging (e.g. UDS), host action correlation. Wire types in `qwen-protocol`. |
| `packages/core/src/telemetry/`, `utils/` logging | `qwen-telemetry` | Structured tracing, run/session logs, OTel export, redaction, retention. |
| `packages/core/src/output/`, `io/`, `i18n/`, `utils/` (paths etc.) | owning crate (`qwen-types`, `qwen-tui`, `qwen-cli`) | Split by consumer; no shared junk-drawer crate. Path/symlink primitives in `qwen-types`/`qwen-sandbox`; locale strings in `qwen-tui`/`qwen-cli`. |
| `packages/cli/src/startup/`, `framework/`, `commands/`, `config/`, `core/`, `installation/`, `brand.ts`, `qwen.tsx` | `qwen-cli` | Binary entrypoint, startup mode selection, command tree, product assembly, installation/update flows. |
| `packages/cli/src/headless/`, `sdk/`, `worker/`, `nonInteractiveCliCommands*` | `qwen-sdk` | Headless execution, stream-json/NDJSON SDK protocol, worker adapters, command catalog. Reserve stdout/stderr as wire channels. |
| `packages/cli/src/acp/` | `qwen-acp` | ACP transport/session adapter over engine/session APIs. |
| `packages/cli/src/ui/`, `ink/`, `session/` UI state | `qwen-tui` | Interactive terminal UI, keybindings, layout, dialogs, permission prompts, auth UI, theming, i18n rendering. |
| `packages/cli/src/spellcheck/`, `utils/`, `services/`, `patches/` | owning crate (`qwen-tui`/`qwen-cli`/`qwen-sdk`) | Port only behavior still required; platform patches become Rust platform code or are dropped with an ADR. |
| Scripts: `scripts/generate-settings-schema.ts`, `generate-embedded-*`, build/bundle | `xtask` or `qwen-cli` build tooling | Reproduce schema/asset generation as reproducible Cargo tooling; verify generated artifacts in CI. |
| All `AGENTS.md` test/architecture rules | Applied per owning crate | Port the intent of `packages/*/AGENTS.md`, not their Node-specific commands. |

---

## 4. Porting Phases and Exit Criteria

Do not attempt a big-bang port. Each phase must leave the workspace compiling,
tested, and documented.

1. **Phase 0 — Contracts and fixtures**
   - Inventory every TS module against the module card.
   - Extract golden fixtures from TS tests: settings merge/trust, CLI parsing,
     provider request/response and SSE, transcript conversion, tool results,
     permissions, MCP schema sanitization, skill/agent discovery, NDJSON stream.
   - Establish CI skeleton, lint config, `deny.toml`, fuzz harness stub,
     parity matrix. Exit: CI green on an empty workspace skeleton.
2. **Phase 1 — Foundations**
   - `qwen-types`, `qwen-protocol`, `qwen-config`, `qwen-resource`,
     `qwen-telemetry`. Exit: settings schema equivalence and resource scope
     parity tests pass.
3. **Phase 2 — Model connectivity**
   - `qwen-client`, `qwen-auth`, auth storage. Exit: mock-server parity for
     providers, streaming, retries, errors, proxy, cancellation; no leaked
     credentials in logs/traces.
4. **Phase 3 — Tools and security boundary**
   - `qwen-permissions`, `qwen-sandbox`, `qwen-tools`, `qwen-mcp`,
     `qwen-hooks`, `qwen-skills`, `qwen-resource` runtime policy. Exit:
     permission/trust parity, process sandbox tests, MCP schema/output tests,
     no shell interpolation paths.
5. **Phase 4 — Agent runtime and persistence**
   - `qwen-agents`, `qwen-engine`, `qwen-session`, `qwen-memory`,
     `qwen-plugins`, `qwen-workflows`. Exit: scripted conversation parity,
     compression/session/history/cron tests.
6. **Phase 5 — Interfaces**
   - `qwen-cli`, `qwen-tui`, `qwen-sdk`, `qwen-acp`. Exit: CLI flag/exit-code
     parity, headless/NDJSON snapshot parity, ACP integration tests, TUI
     escape-sanitization and snapshot tests.
7. **Phase 6 — Hardening and cutover**
   - Fuzzing, Miri, loom, cross-platform matrix, benchmarks, SBOM/release
     signing, migration docs. Exit: all gates in §7 pass and the parity matrix
     has no unexplained gaps.

---

## 5. Modern Rust Engineering Standards

### Toolchain and workspace

- Use the **Rust 2024 edition** and the current stable toolchain pinned by
  `rust-toolchain.toml` (including `rustfmt` and `clippy`).
- Declare an explicit MSRV in `Cargo.toml` and test it in CI.
- Use Cargo workspace inheritance for edition, rust-version, license, lints,
  and common dependency versions. `resolver = "3"`.
- Commit `Cargo.lock`; builds and CI MUST use `--locked`.

### Lints and formatting

- Configure workspace lints centrally and inherit in every crate:
  - Rust: `unsafe_code = "forbid"` (exceptions require explicit per-crate
    opt-in with ADR and review), `missing_docs = "warn"` at minimum for
    libraries, `unused_crate_dependencies` where practical.
  - Clippy: `pedantic`, `nursery`, `cargo` groups plus correctness/suspicious
    denied. Deny `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`,
    `dbg_macro` in non-test code (allow in tests via `clippy.toml` /
    `#[cfg(test)]`).
- Format with `rustfmt` using stable options only; CI runs
  `cargo fmt --all --check`.
- Keep code warning-free with `-D warnings`.

### Error handling

- Libraries expose typed errors with `thiserror`; binaries may use `anyhow` at
  the outer boundary only.
- Never match on error strings; preserve source chains.
- No `unwrap`/`expect`/`panic!`/indexing that can panic on untrusted input in
  production paths. Use checked conversions and explicit bounds.
- Errors and logs MUST NOT contain secrets, tokens, raw auth headers, or
  unredacted user file contents.
- Map domain errors explicitly to CLI exit codes and protocol error payloads
  to preserve parity.

### Domain modeling and APIs

- Use newtypes and enums instead of primitive/string soup for IDs, paths,
  permission modes, endpoints, and protocol variants.
- "Parse, don't validate": construct validated types at trust boundaries.
- `serde` deserialization of external input uses `deny_unknown_fields` where
  the TS contract rejects unknown keys; otherwise document and test the
  difference. Use `schemars` for generated JSON schemas and diff against
  `schemas/settings.schema.json` in tests.
- Mark extensible public enums/structs `#[non_exhaustive]`; avoid exposing
  implementation types in public APIs.
- Public APIs need rustdoc, examples where useful, and semver review via
  `cargo-semver-checks` once published (keep internal crates unpublished).
- No global mutable state. Immutable process-wide state uses `OnceLock`; shared
  services are injected explicitly.
- Prefer borrowing and streaming over cloning large transcripts or file
  contents; enforce size limits on buffered data.

### Async, concurrency, and cancellation

- Use Tokio consistently. Never perform blocking I/O, DNS, or CPU-heavy work
  on async worker threads; use `spawn_blocking` or dedicated pools.
- Every network/process operation has a timeout and a cancellation path
  (`CancellationToken`, `select!`, `JoinSet`). Propagate cancellation cleanly.
- Use bounded channels for backpressure. No unbounded queues for streams,
  events, or tool output.
- Do not hold `std::sync::Mutex` guards across `.await`. Prefer message passing
  or `tokio::sync` primitives with documented lock ordering.
- Detached tasks are forbidden unless they are owned by a supervisor with
  shutdown semantics.
- Shared types crossing tasks must be `Send + Sync`; document invariants.
- Verify concurrency-sensitive code with `loom` tests where feasible.

### Observability

- Use `tracing` with structured fields; never `println!`/`eprintln!` for
  diagnostics.
- Preserve run-level and session-level logging behavior from
  `packages/core/AGENTS.md` (structured JSONL segments, diagnostics persisted
  under the config root).
- Apply redaction at the subscriber/field layer, not only at call sites.
- OTel/metrics export is opt-in and configurable; respect offline/disabled
  mode.

### Dependencies

- Prefer the standard library and already-approved crates. Adding a dependency
  requires: maintenance/health check, license check, advisory check, minimal
  feature set (`default-features = false` where possible), and rationale in
  the PR.
- No git, path (outside workspace), or unmaintained dependencies. No duplicate
  heavy runtimes or multiple TLS stacks.
- Review and minimize `build.rs` and proc-macro dependencies; they execute at
  build time and are part of the trusted computing base.
- Keep `cargo tree -d` clean unless duplication is justified.

---

## 6. Security Requirements (Modern Standards)

Target baseline: **OWASP ASVS 5.0**, current **OWASP Top 10**, **OWASP Top 10
for LLM Applications (2025)** and agentic AI security guidance, plus RustSec
advisories. Treat Qwen Code as a high-privilege local agent: it reads source
code, executes commands, edits files, and talks to remote LLM/MCP servers.

### 6.1 Threat model and trust boundaries

Maintain a threat model covering at least these untrusted inputs:

- Model output (text, tool calls, code, markdown, terminal escapes).
- Tool results, MCP tool definitions/results/elicitation, hook outputs.
- Workspace files, skills/agents/commands/output-styles, plugin manifests and
  code, project settings.
- Remote LLM endpoints, custom OpenAI-compatible endpoints, proxies, MCP
  servers, OAuth redirects.
- Environment variables, CLI arguments, pasted/attached content.

Apply STRIDE per boundary. Security controls are fail-closed: unknown tool,
unknown permission mode, unparseable policy, or unsupported sandbox MUST deny
or error, never silently allow.

### 6.2 Secrets and credentials

- Use `secrecy` (`SecretString`/`SecretBox`) and `zeroize` for credentials.
  Never derive `Debug`/`Serialize`/`Display` on secret-bearing types.
- Store tokens/API keys only in OS keyring where supported or in files with
  `0600` permissions, atomic creation, and symlink-safe paths. Follow parity
  with existing token storage and file locks.
- Never place secrets in command-line arguments, process titles, environment
  variables passed to child tools, logs, error messages, telemetry, crash
  output, or test snapshots.
- Environment expansion (`$VAR`) in MCP/plugin/settings config uses an explicit
  allowlist/pattern and must not read unrelated process secrets into prompts.
- Redact `Authorization`, cookies, API keys, and tokens in HTTP debug traces
  and provider error bodies.

### 6.3 Network and TLS

- Use `rustls` (ring/aws-lc-rs backend as approved). Do not use native-tls /
  OpenSSL unless a platform requirement is approved by ADR.
- Certificate and hostname verification MUST always be enabled. Never add a
  "skip TLS verification" path.
- Parse URLs with a standards-compliant parser. Restrict schemes (HTTPS by
  default; HTTP only for explicitly configured localhost/dev endpoints).
- Protect custom endpoints and MCP URLs against SSRF/DNS rebinding: validate
  resolved addresses against loopback/private/link-local/metadata rules unless
  explicitly allowed, and pin/validate across redirects.
- Redirect policy: bounded count, re-validate scheme/host, never forward
  credentials across origins.
- Enforce connect/read/idle timeouts, maximum header/body sizes, decompression
  limits, and SSE event/line limits. Stream responses with bounded memory.
- Proxy support must not leak proxy or origin credentials to other hosts.
- OAuth: Authorization Code + PKCE (S256), `state` validation, loopback redirect
  only, token bound to issuer/audience/origin, secure token storage, no token
  logging.
- Do not log full request/response bodies by default. Debug capture is explicit
  and redacted.

### 6.4 Process execution, filesystem, and sandboxing

- Never build shell command strings from untrusted values. Execute with explicit
  `argv`, `env`, and `cwd`. Shell invocation happens only when the tool/contract
  explicitly requests a shell and the permission model approves it.
- Preserve shell permission/read-only validation semantics from the TS
  implementation; treat parsing as security-sensitive and fuzz it.
- Sanitize child environments (remove unrelated secrets), validate `cwd`, and
  handle signals/process groups so child trees cannot outlive cancellation.
- Run model-initiated commands inside the strongest available sandbox:
  Linux Landlock + seccomp, macOS Seatbelt, Windows Job Objects/AppContainer or
  equivalent, with explicit fallback policy. Fallback behavior must be visible
  and must not silently claim sandboxing.
- Enforce resource limits (CPU, memory, output size, PTY buffer, wall-clock
  timeout) and cap captured output.
- Filesystem paths: canonicalize and validate; handle symlinks, `..`, Windows
  separators/UNC, and case-insensitive filesystems. Prevent TOCTOU where
  possible (`openat`/capability handles). Respect workspace trust, home-dir
  protection, and additional-directory rules exactly.
- Writes use atomic temp-file + fsync + rename where the contract requires
  durability; sensitive files are created with restrictive permissions from the
  start. Lock files must handle stale locks and crashes.
- File watching must not follow symlinks outside allowed roots and must honor
  depth/ignore policies.

### 6.5 LLM, tools, MCP, hooks, and plugins

- All model/tool/MCP/hook/plugin output is untrusted input. Never treat model
  text as authorization, configuration, or a trusted file path/command.
- Permission checks occur in trusted Rust code outside the model loop; model
  output can only request an action, never approve it. Preserve default-deny
  and auto-mode classifier semantics.
- Validate MCP tool input/output against schemas; enforce size/depth limits;
  sanitize tool names and JSON schemas. Preserve MCP output validation and
  schema sanitizer behavior.
- Prompt-injection defenses: clearly delimit untrusted content, do not elevate
  instructions found in files/web/MCP output, and keep system policy separate
  from untrusted transcript data.
- Sanitize terminal output before rendering or logging: strip/replace ANSI
  CSI/OSC/DCS and other control sequences from untrusted text, neutralize
  bidi/control characters where they can spoof UI, and handle invalid UTF-8
  lossily. Keep legitimate styling under UI control.
- Skills/agents/hooks/plugins from project scope require trust; project config
  cannot enable execution or bypass permissions without explicit trust and
  approval. Plugin loading must validate manifests/paths and stay within allowed
  roots.
- Code mode / embedded execution (if ported) uses the sandbox and explicit
  permissions; no ambient authority.
- Record security-relevant events (approvals, denials, sandbox fallback,
  plugin/hook execution) in audit/diagnostic logs without secrets.

### 6.6 Input handling, parsing, and memory safety

- Bound all parsing of untrusted data: JSON depth/size, SSE line/event size,
  config/frontmatter size, HTTP bodies, grep/glob results, transcript size.
- Reject or error safely on invalid UTF-8, malformed JSON/YAML/TOML, and
  truncated streams; preserve parity error categories.
- `unsafe` is forbidden by default. Any exception requires an ADR, a
  `// SAFETY:` proof comment, Miri coverage, and security review; prefer safe
  abstractions (`rustix`, `cap-std`, well-audited crates).
- Fuzz all parsers and protocol decoders with `cargo-fuzz`; add property tests
  for invariants. Keep fuzz corpus regressions as unit tests.

### 6.7 Cryptography

- Use only vetted crates (RustCrypto, ring/aws-lc-rs, `subtle`, `argon2`,
  `rand`/`getrandom`). Never implement cryptographic primitives or protocols.
- Use OS CSPRNG (`OsRng`/`getrandom`) for tokens, nonces, and IDs. Compare
  secrets in constant time. Use established libraries for password hashing and
  key derivation if needed.
- Do not invent custom encryption or token formats. Follow existing TS
  cryptographic contracts only if they are sound; otherwise document an ADR.

### 6.8 Privacy, logging, and telemetry

- Telemetry/OTel export is disabled unless configured/opted in. Redact secrets
  and PII; do not log full prompts/file contents by default beyond parity
  requirements. Log files/directories use restrictive permissions and bounded
  retention.

### 6.9 Supply chain and release integrity

- Commit `Cargo.lock`; CI runs `--locked`.
- `cargo-deny check` enforces: `advisories`, `bans`, `licenses` (allowlist
  compatible with Apache-2.0, e.g. Apache-2.0/MIT/BSD/ISC/Unicode/Zlib;
  copyleft requires approval), and `sources` (crates.io/approved registry only).
- Run `cargo-audit` and maintain `cargo-vet` supply-chain audits/imports.
  New or updated dependencies require audit coverage or documented exception.
- Produce an SBOM (CycloneDX via `cargo-cyclonedx` or equivalent) per release
  and embed/retain it; generate provenance per SLSA v1.0 in CI where release
  artifacts are built.
- Sign release artifacts and checksums (Sigstore/cosign or minisign) and verify
  signatures in installers. Use reproducible builds where practical.
- Track OpenSSF Scorecard recommendations; enable automated dependency updates
  (Renovate/Dependabot) and promptly triage RustSec advisories.
- Build scripts and proc macros are reviewed like executed code; minimize them
  and avoid network/filesystem access at build time.

---

## 7. Testing and CI Gates

### Required test layers

- Unit tests beside implementation (`#[cfg(test)]`), no network/filesystem
  side effects unless isolated in temp dirs.
- Integration tests in `crates/<crate>/tests/`; use `qwen-testkit` fixtures and
  local mock servers (`wiremock` or equivalent). Tests MUST NOT call real LLM or
  internet endpoints.
- Parity tests against fixtures extracted from TypeScript tests and generated
  transcripts/settings/schemas. Use `insta` snapshots for protocol/CLI output;
  review snapshot diffs deliberately.
- Property tests (`proptest`/`bolero`) for parsers, merge rules, path handling,
  and permission evaluation.
- Fuzz targets (`cargo-fuzz`) for SSE, JSON/protocol parsing, settings/Toml,
  frontmatter, shell-permission parsing, MCP schema sanitization, terminal
  sanitization, and tool argument parsing.
- Concurrency tests with `loom` where atomics/locks are security- or
  correctness-critical; `cargo miri test` for Miri-covered crates.
- Cross-platform matrix: Linux (glibc + musl), macOS, Windows; test path,
  symlink, process, and sandbox behavior per platform.
- Benchmarks (`divan`/`criterion`) for hot paths (SSE parsing, large file
  search, transcript conversion); guard against regressions where practical.
- Coverage via `cargo-llvm-cov`; security-critical crates should target high
  coverage of deny/error branches.

### Mandatory CI gates (all must pass)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo nextest run --workspace --locked   # if nextest is adopted
cargo test --workspace --doc --locked
cargo audit
cargo deny check
cargo vet --locked                       # once vet baseline exists
cargo miri test -p <miri-covered-crates> # scheduled or per changed crate
cargo fuzz run <target> -max_len=4096 -runs=... # smoke on parser changes
cargo semver-checks check-release        # for published/public APIs when applicable
```

Also required in CI/PR:

- Build with `--locked` and the pinned toolchain; test MSRV job.
- Schema equivalence check for `schemas/settings.schema.json`.
- No new `unsafe` without approval; no ignored lints without justification.
- Secret scanning and dependency review on PRs; license/SBOM check on release.

---

## 8. Agent Working Rules

### Before writing code

1. Read the relevant TypeScript implementation, its tests, and the owning
   package `AGENTS.md` (e.g. `packages/core/AGENTS.md`,
   `packages/cli/AGENTS.md`, `packages/resource/AGENTS.md`).
2. Identify the exact contract (inputs, outputs, errors, side effects,
   permissions, persistence, logging) and add/extend a fixture or parity test
   first.
3. Check this module card for crate ownership; if ownership is unclear, propose
   a change to this file rather than creating a dangling module.
4. For security-sensitive areas (permissions, sandbox, network, secrets, MCP,
   hooks/plugins, path handling, terminal output), state the threat and the
   fail-closed behavior in the PR/commit description.

### While implementing

- Keep one logical module/feature per PR. Small, reviewable diffs.
- Port behavior, not syntax. Do not introduce `serde_json::Value` plumbing where
  typed structs fit; do not mirror TS `any`.
- Keep TypeScript untouched except for documented oracle bug fixes.
- Prefer explicit errors over silent fallbacks. Never swallow permission,
  sandbox, or validation errors.
- Preserve stdout/stderr discipline: headless/stream-json stdout is a wire
  format; diagnostics go to tracing, not raw console output.
- Add tests for both allow and deny/error paths; security tests must assert
  fail-closed behavior.
- Update this `AGENTS.md` when you add/move a crate or change ownership,
  dependency direction, or a porting invariant.
- Any deliberate deviation from TS behavior requires an ADR under
  `rust/docs/adr/` before merge.

### Forbidden patterns

- `unsafe` without ADR + `// SAFETY:` + Miri coverage.
- `unwrap()`/`expect()`/`panic!` on request, config, file, or protocol data in
  production paths.
- Shell string interpolation with untrusted input; `sh -c` by default.
- Logging or displaying secrets/tokens; deriving `Debug` on secret types.
- Disabling TLS verification or adding insecure transport fallbacks.
- Adding dependencies with unknown license/advisories or git dependencies.
- Reading/writing outside allowed workspace/home/config roots without explicit
  permission.
- Using model/tool/MCP text as permission, config, or trusted path/command.
- Rendering untrusted terminal text without escape/control sanitization.
- Weakening a test/permission/security check to make parity pass.
- Running full benchmark/fuzz/network suites by default in unit tests.

### Definition of Done (PR checklist)

- [ ] Owning crate identified and no dependency-direction violations.
- [ ] Behavior matches TS contract; parity/fixture tests added and passing.
- [ ] Allow, deny, error, timeout, and cancellation paths covered.
- [ ] No secrets in code/logs/errors/snapshots; redaction respected.
- [ ] Security review completed for sensitive boundaries; fail-closed verified.
- [ ] `cargo fmt`, `clippy -D warnings`, relevant tests, `cargo deny`, and
      `cargo audit` pass locally.
- [ ] Docs/rustdoc updated; `rust/AGENTS.md` module card updated if needed.
- [ ] No new `unsafe`, `unwrap`, hidden network calls, or unvetted dependencies.
- [ ] Parity matrix and ADR (if deviation) updated.

---

## 9. Decisions and Compatibility Records

- Record architectural or behavioral deviations in `rust/docs/adr/` using a
  lightweight ADR template (context, decision, alternatives, security impact,
  parity impact, migration/cutover).
- Track unimplemented/deferred features in a parity matrix (e.g.
  `rust/docs/parity.md`) with owner, rationale, and fail-closed behavior.
- When TypeScript and Rust disagree, a failing parity test or fixture is the
  arbiter; investigate whether the TS behavior is accidental or contractual
  before porting it. Security controls take precedence over bug-for-bug parity.
