# ADR 0005: Explicit subprocess hardening fallback policy

## Context
The porting guide requires model-initiated commands to run in the strongest
available kernel sandbox (Landlock+seccomp, Seatbelt, Job Objects) with a
visible fallback policy. This milestone did not implement platform kernel
sandbox backends.

## Decision
All subprocesses use explicit argv or an explicit shell tool request, a
sanitized environment allowlist, validated cwd, bounded stdout/stderr, wall-
clock timeout, and process-group termination. `sandbox_report()` enumerates
enforced and unavailable controls, and `qwen doctor` prints both lists so the
fallback is visible rather than silently claiming sandboxing. Permission mode
defaults to `default`; execute-risk tools require explicit approval unless an
operator configures bypass mode (which can be disabled with
`security.disableYoloMode`). Unattended/ACP paths use `DenyAllApprover`.

## Alternatives
- Claim kernel sandboxing without enforcement: forbidden.
- Refuse to run all commands until kernel sandboxing exists: would break the
  shell tool contract for approved actions; visible fallback plus approvals is
  the documented transitional policy.

## Security impact
The residual risk is filesystem/network access by an approved child process
within OS permissions. Approval prompts show sanitized/truncated commands;
secrets are stripped from child environments; output is capped and redacted.
Kernel sandboxing remains a release blocker tracked in `docs/parity.md`.

## Parity impact
Tool behavior matches the contract, while platform-specific sandbox backends
and PTY support remain deferred.

## Migration/cutover
Add per-platform sandbox backends (Landlock/seccomp on Linux, Seatbelt on
macOS, Job Objects on Windows) behind the existing `ProcessRequest` API and
change `sandbox_report` only when enforcement is verified by integration tests.
