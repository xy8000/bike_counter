# 189 — Document the rollup rebuild procedure

Status: merged as `6310204` (#80)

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

1. **What the flag means** — false: analytics read `measurements` (slower, correct), the job recomputes;
   true: analytics read the rollups.
2. **The statement and its timing** — one `UPDATE`; the job runs on its cron (default every 15 min); a
   tick that finds a run in progress is **skipped, not queued**, so the rebuild starts at the next tick;
   with `scheduled_jobs_enabled = false` nothing happens until a restart.
3. **When the statement is not enough** — three traps, all of them review findings against the first
   draft of this document:
   - the backfill **upserts and never deletes**, so a changed bucket key (timezone, bucket edge,
     `resolution_seconds` derivation) leaves orphan rows that the read path sums;
   - raw data that was deleted or reloaded leaves buckets with nothing to overwrite them;
   - an **interrupted** backfill already filled `measurement_channel_bounds` up to its last committed
     chunk, and the job derives its next range from that table — so the retry covers only the beginning
     of the history, succeeds, and flips the flag to `TRUE` with the rest unaggregated. Truncate
     `measurement_channel_bounds` as well, or the undercount is permanent.
4. **Order matters** — clear the flag first, wait past the 5 s readiness TTL, *then* truncate;
   truncating first leaves a window in which the analytics still read the empty rollups and answer with
   zeros.
5. **What to expect while it runs** — totals stay correct but the graphs are slower; while the bounds
   table is empty the native width is unknown, so graphs are served at the requested width (the shape
   #74 fixed) until it heals; there is **no progress indicator** (the `jobs` row shows liveness, the
   chunk loop logs nothing).
6. **Verification** — the state row; `bounds_rows = channels_with_data` instead of a bare `NULL`
   count; a symmetric `EXCEPT` comparison of per-channel totals between `measurement_daily` and
   `measurements`; and one API call that **actually reads the rollups** (`resolution=day` plus a pinned
   `as_of`, because `resolution=hour` is served from the raw table and would prove nothing).
7. **Widths** — only `NULL` widths are filled and `GREATEST` never lowers one, so `resolution_widths_filled`
   needs no reset but a plain rebuild re-derives no existing width.

The freshness of the readiness flag is stated as "within the 5 s window, no restart" — which is only
true because plan 188 replaced the unbounded cache. The two plans are therefore linked in both
directions; this document must be updated if the TTL ever changes materially.

The first draft of the README section claimed that a failed or cancelled backfill retries over the same
range, that clearing the flag suffices for any logic change, and that widths are re-derived by every
backfill. An independent fact-check against the code showed all three to be wrong (see the plan
history); the section now states the narrower, correct promises, and the `EXCEPT` check is the one that
actually catches the two silent-failure modes.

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
