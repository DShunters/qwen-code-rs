# ADR 0007: Exact five-field cron matching

- Status: Accepted
- Date: 2026-12-29
- Amends: ADR 0003
- Owners: qwen-workflows, qwen-cli

## Context
ADR 0003 accepted a restricted cron parser and a conservative 3600-second
interval approximation for scheduled tasks. The TypeScript behavior in
`packages/core/src/cron/cron-parser.ts` supports the standard five-field subset
(`minute hour day-of-month month day-of-week`) with wildcards, single values,
steps, ranges, lists, Sunday-as-7 normalization, and Vixie OR day semantics.
The approximation could run tasks at the wrong times or delay a daily task by
up to an hour, which is not acceptable for parity.

## Decision
`qwen-workflows` parses and evaluates the same five-field subset:

- Field syntax: `*`, `N`, `*/N`, `N-M`, `N-M/S`, and comma-separated lists.
- Ranges are validated per field; day-of-week accepts `7` as Sunday alias.
- Names (`MON`), `L`, `W`, and `?` are rejected fail-closed.
- `compute_next_cron_run` finds the next matching minute strictly after the
  supplied timestamp using the caller's UTC offset (local offset by default,
  fallback UTC if the platform cannot provide it), with the same bounded
  iteration guard as the TypeScript oracle (`366 * 24 * 60` iterations).
- When both day-of-month and day-of-week are constrained, either matching is
  sufficient (standard Vixie/cron parity).
- `TaskStore::add` rejects schedules with no reachable next run instead of
  persisting an ambiguous task, and `take_due` advances `next_run_at` to the
  exact next matching slot.
- Deterministic offset-aware `TaskStore` helpers support tests and callers
  that need a fixed timezone.

`@every N(s|m|h)` remains supported with a 60-second minimum. The background
daemon, session ownership, budgets/jitter, and full `cronToHuman` UI text remain
deferred as noted in `docs/parity.md`.

## Alternatives
- Keep the 3600-second approximation: rejected; mis-schedules daily/hourly jobs.
- Add a full cron crate: unnecessary; the supported subset is small and
  porting it with golden tests keeps the dependency/attack surface unchanged
  beyond the `time` crate's `local-offset` feature.
- Evaluate only in UTC: rejected; upstream interprets cron fields in local time.

## Security impact
The parser is bounded, table-driven, and rejects malformed input rather than
falling back. No shell or process execution is involved, persisted task bytes
remain size-limited and written atomically with private permissions, and
scheduled runs continue to use `DenyAllApprover` for unattended execution.
The `time` `local-offset` feature uses the platform C runtime through `time`'s
reviewed dependency; it adds no new runtime crate to the lockfile.

## Parity impact
Restores exact five-field cron timing for the supported subset and removes the
hourly approximation gap. Remaining scheduling gaps are explicit in
`docs/parity.md`: no in-process daemon, session task ownership, per-task
budgets, jitter, or human-readable cron descriptions.

## Cutover and tests
Unit tests in `crates/qwen-workflows/src/lib.rs` cover expansion, Sunday alias,
lists/ranges/steps, rejected syntax, exact minute rollover, weekday and OR
day semantics, timezone offsets, unreachable dates, and task-store advance.
`cargo fmt`, clippy with warnings denied, workspace tests, doc tests,
`cargo deny check`, and `cargo audit` remain required gates.
