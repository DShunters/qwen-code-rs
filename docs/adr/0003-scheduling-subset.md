# ADR 0003: Persistent scheduled tasks with a restricted schedule subset

- Status: Accepted (amended by ADR 0007)
- Date: 2026-12-28

## Context
Qwen Code workflows/cron support background scheduling. A full cron expression
engine and daemon supervisor are outside this milestone, but silently
mis-scheduling tasks or claiming full cron parity is not acceptable.

## Decision
`qwen-workflows` persists up to 256 tasks in `<config_dir>/scheduled_tasks.json`
with atomic private writes. Accepted schedules are `@every <N><s|m|h>` (minimum
60 seconds) and simple 5-field cron expressions whose fields are `*` or a single
in-range integer. Complex cron syntax (ranges, lists, steps, names) is rejected
fail-closed. Simple fixed-field schedules currently advance on a conservative
3600-second interval and this approximation is recorded as a known parity gap.

## Alternatives
- Add a full cron crate now: more dependency/supply-chain review and schedule
  semantics to verify; deferred.
- Run tasks without persistence: loses last-run/next-run observability.

## Security impact
Task prompts are bounded and stored privately; scheduled runs use the same
permission manager and `DenyAllApprover` (headless fail-closed) as other
unattended execution. No model text can create or alter scheduled tasks.

## Parity impact
Exact 5-field cron firing times and background task/worker runtime are deferred
(see `docs/parity.md`). `qwen cron tick` executes due tasks deterministically
and is suitable for an external timer.

## Migration/cutover
Replace the interval approximation with exact field matching after adding
golden parity fixtures; keep rejecting unsupported syntax until then.

## Amendment
ADR 0007 replaced the simple-field 3600-second approximation with full
standard five-field expansion and exact next-run matching. The persisted task
format and `qwen cron tick` external-timer workflow are unchanged; background
daemon/ownership/budget/jitter work remains deferred.
