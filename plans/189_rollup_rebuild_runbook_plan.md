# 189 — Document the rollup rebuild procedure

Status: implemented

## Problem

Clearing `measurement_rollup_state.backfilled` is the only supported way to rebuild the hourly/daily
rollups — the job treats it as "backfill from scratch" — and #76 made that semantics load-bearing (a
full backfill re-runs the width fill). It was documented nowhere:

- nothing in `README.md`, `plans/` or `scripts/` said how to trigger a rebuild;
- nothing said a `TRUNCATE` of the derived tables is also required when the *raw* data changed, because
  the job upserts over the history and never deletes;
- nothing said what the API serves while the rebuild runs;
- and until plan 188, a rebuild announced in SQL was invisible to a running process anyway.

The knowledge existed only as the sum of plan 126, plan 185 and the job's source.

## Approach

An operator-facing section in `README.md`, next to the capacity model, because that is where the
operational contract of the service already lives (timeouts, pool sizes, health endpoints). It covers:

1. **What the flag means** — false: analytics read `measurements` (slower, correct), the job rebuilds;
   true: analytics read the rollups.
2. **The statement** — one `UPDATE`, and that the job runs on its cron (default every 15 min), that an
   active run ends first, and that a failed backfill leaves the flag false so the next tick retries.
3. **When the statement is not enough** — a rebuild after raw data was deleted or reloaded also needs a
   `TRUNCATE` of `measurement_hourly`, `measurement_daily`, `measurement_channel_bounds`, because the
   full backfill upserts and never deletes. This is the trap the issue was really about.
4. **What to expect while it runs** — correct but slower numbers, duration scaling with history ×
   channels, where to watch progress.
5. **Verification** — the state row, row counts per table, the count of channels whose width is still
   `NULL`, and one graph call to compare before and after.
6. **That the width fill needs no separate reset** — a full backfill re-derives every channel's native
   width.

The freshness of the readiness flag is stated as "within the 5 s window, no restart" — which is only
true because plan 188 replaced the unbounded cache. The two plans are therefore linked in both
directions; this document must be updated if the TTL ever changes materially.

Cross-links were added from plan 126 (the design of the rollups) and plan 185 (the width fill), so the
next reader reaches the runbook from either direction.

## Verification

- The statements were taken from the code, not from memory: `run_if_due` → `execute_full` →
  `mark_rollups_ready` in `backend/src/core/application/measurement_rollup_service.rs`; the cron default
  from `DEFAULT_MEASUREMENT_ROLLUP_CRON`; the upsert-not-delete behaviour from the `ON CONFLICT DO
  UPDATE` statements in `measurement_repository.rs`; the 5 s window from `READINESS_TTL` in plan 188.
- The BFF path in the example is the one the Playwright suite already calls
  (`/api/bff/station-detail/{id}/graphs/{timeframe}`), so a copy-paste failure would be caught there.
- Documentation only: no code, no test, no gate changes.

## Definition of done

- [x] an operator can rebuild from the repository alone, without reading Rust source
- [x] the `TRUNCATE` precondition for changed raw data is stated, with the reason
- [x] the restart caveat is gone and replaced by the actual TTL behaviour
- [x] the verification step is a copy-pasteable query plus one API call
- [x] plans 126 and 185 link to the section

## Out of scope

- The readiness cache itself (plan 188)
- Changing the rebuild mechanics or making the job delete rows it would otherwise upsert
- A rebuild endpoint on the admin API — a deliberate non-goal; this stays a database-level operation
