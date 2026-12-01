# 185 - Resolution-width fill: one-time work in the rollup job, not the bounds upsert

Status: merged as `f839fb5` (#76)

## Problem

`#70` / PR #74 added `measurement_channel_bounds.resolution_seconds` (V29) and
needed to fill it once for rows that already existed. The fill was put **inside**
the steady-state bounds upsert in the Postgres adapter
(`backend/src/adapter/driven/postgres/measurement_repository.rs:1442-1471` at
b553663, inside `refresh_rollups`), which means:

- every rollup refresh first runs a table-wide `SELECT EXISTS (… resolution_seconds
  IS NULL)` probe (`:1447-1453`) — a full scan of the bounds table on a path the
  job takes on every tick, for a condition that is true exactly once per
  deployment;
- when the probe is true the adapter runs an unbounded `UPDATE … FROM
  measurement_daily` (`:1454-1471`), i.e. a **data migration inside a driven
  adapter**, on a hot path, guarded by a probe over the very data it fills. A
  killed refresh leaves the work half done with no record of it, and the
  "migration" silently runs again on the next refresh of every chunk.

The repo already has an established shape for exactly this: `V24` and `V25` both
state that the one-time backfill "runs in the `measurement_rollup` job, never in
the migration", guarded by the job's own state table
(`measurement_rollup_state.backfilled`). Issue #72 asks the width fill to follow
that pattern.

## Root cause

The decision "does this deployment still owe the width fill?" was expressed as a
query over `measurement_channel_bounds` inside the adapter's transactional
refresh, so the adapter both **decides** and **performs** a schema-data
migration. The job that owns the lifecycle of `measurement_daily` /
`measurement_channel_bounds` (`MeasurementRollupService`) never learns about it,
and the state table records nothing, so a rebuild of the rollup targets cannot be
observed either.

## Approach

1. **The upsert stays pure.**
   `PostgresMeasurementRepository::refresh_rollups` keeps the
   `INSERT … ON CONFLICT DO UPDATE` with `LEAST`/`GREATEST` +
   `MAX(resolution_seconds)` exactly as shipped. The `EXISTS` probe and the
   `UPDATE … FROM measurement_daily` are **removed**, with no replacement in that
   transaction (the diff there is −31/+4 lines, and the 4 added lines are the
   comment saying where the fill went).

2. **The fill moves to the application layer's decision + a new adapter method.**
   - Port (`backend/src/core/domain/measurements/repository_port.rs`):
     - `resolution_widths_filled() -> Result<bool, DomainError>` — "has this
       deployment already run the one-time fill?" Defaults to `Ok(true)` so
       rollup-unaware doubles never attempt it (same defaulting convention as
       `rollups_ready()`).
     - `fill_resolution_widths() -> Result<u64, DomainError>` — "fill every
       unknown width from the rollup that already carries the per-row widths,
       and record completion atomically; return how many rows were filled".
       Defaults to `Ok(0)`.
     The application layer only ever asks these two questions; it contains no SQL
     and no `pg_`-flavoured logic.
   - Adapter: `fill_resolution_widths` runs, in **one transaction** that takes the
     same `pg_advisory_xact_lock(ROLLUP_REFRESH_LOCK_KEY)` as a refresh and the
     same statement-timeout exemption, the idempotent
     `UPDATE measurement_channel_bounds b … WHERE b.resolution_seconds IS NULL`
     followed by `UPDATE measurement_rollup_state SET resolution_widths_filled =
     TRUE`. Atomicity is the point: either the widths *and* the marker commit, or
     neither does (so a crashed fill is retried, never recorded as done).
     `resolution_widths_filled` reads the state row directly — **not** cached the
     way `rollups_ready` is, because a cached `true` would hide an operator's
     re-arm until restart.

3. **The marker lives in `measurement_rollup_state`** —
   `V30__add_rollup_resolution_widths_filled.sql` adds
   `resolution_widths_filled BOOLEAN NOT NULL DEFAULT FALSE` to the existing
   single-row state table. Why there and not a new table / not inferred from the
   data:
   - it is the table the job already owns and already reads for `backfilled`, so
     the job's "what is left to do" is one row lookup, matching the V24/V25
     pattern the issue points at;
   - it is a *separate* column rather than a reuse of `backfilled` because the two
     facts have different meanings and different lifecycles: `backfilled` gates
     which **source** the analytics read (raw vs rollup) and must not be cleared
     for a width re-fill, while this flag only records that the one-time upgrade
     fill ran. Conflating them would turn a cheap width re-fill into a full
     re-backfill of the entire history;
   - a name describing the *fact* (`resolution_widths_filled`) reads like
     `backfilled`, and states what is known instead of what was run.

4. **When the job runs the fill.**
   `MeasurementRollupService::run_if_due` reads `resolution_widths_filled()`
   *before* the readiness/overdue branch: an upgraded deployment whose rollups
   were already backfilled (the common case — `backfilled = TRUE` from V25) would
   otherwise only ever take the "recent window" path and never fill. A pending
   fill now forces a run. Inside `execute`, right after the chunk loop and while
   the job lock and heartbeat are still held, the service calls
   `fill_resolution_widths()` when the fill is pending **or the run is a full
   backfill**; the returned row count is logged at `INFO`
   ("filled N channel widths"). A failed fill is logged and leaves the marker
   open — the rollup itself succeeded, so the job is not marked FAILED; the
   still-pending marker makes the next tick retry the (cheap) fill instead of
   re-running a whole history backfill. A state read failure fails closed like
   `rollups_ready()` does: the run is skipped and logged, retried next tick.
   Layering: the service asks; the adapter answers with SQL.

5. **Rebuild handling — the rebuild path re-runs the fill.**
   A rebuild is "the rollup targets were emptied and the job must rebuild them",
   which in this codebase is expressed as `backfilled = FALSE` (the readiness
   flag the analytics use; without it the API would read empty rollups). Every
   full backfill therefore also runs the width fill *after* it has rebuilt
   `measurement_daily`, regardless of the marker. That makes the reset path
   code-guaranteed instead of a manual `UPDATE` an operator can forget:
   - truncating only `measurement_daily`/`measurement_hourly` never loses a width
     (the column lives in `measurement_channel_bounds`), and the steady-state
     upsert re-derives it from `measurements` for every channel it touches;
   - truncating `measurement_channel_bounds` too re-creates the rows with their
     width inside the same upsert;
   - and the full-backfill fill re-fills anything still unknown from the
     just-rebuilt rollup.
   The fill itself is idempotent (`… WHERE resolution_seconds IS NULL`), so
   running it again is always safe; both properties are documented here and
   covered by tests.

6. **No API change.** `resolution_seconds` on the station-detail shell and
   `resolution` on the graphs payloads stay exactly as shipped in #74; only the
   *source* of the stored value changes (job, not upsert). `NULL` keeps meaning
   "unknown width, no clamping".

## Verification

- `backend/src/adapter/driven/postgres/measurement_repository.rs` (CI only, needs
  Docker):
  - `the_bounds_upsert_does_not_fill_widths_outside_its_own_range` — a refresh of
    one channel's range leaves a second channel's `NULL` width untouched (the
    removed statement would have filled it from its daily rows), and the upsert
    keeps an already-set coarser width (`GREATEST`).
  - `the_width_fill_fills_every_unknown_width_exactly_once` — a pre-V29-shaped
    table (bounds row with a `NULL` width, built daily rollup) is filled, the
    marker flips, and the second call is a no-op that returns 0 and does not
    overwrite a width that was set in between.
  - `rebuilding_the_rollups_restores_the_channel_widths` — truncate the rollup
    targets + re-arm the state row: the raw fallback reports "unknown", a refresh
    re-derives the width from the raw rows, and the fill then reports 0.
- `backend/src/core/application/measurement_rollup_service.rs` (no Docker):
  `the_backfill_fills_the_pending_channel_widths_once` (and a second run does not
  fill again), `a_pending_fill_runs_even_when_the_rollups_were_already_backfilled`,
  `a_rebuild_reruns_the_width_fill_even_when_the_marker_is_set`,
  `a_failed_fill_leaves_the_marker_open_without_failing_the_refresh`,
  `skips_when_the_width_fill_state_cannot_be_read`.
- Gates: `cargo fmt --check`, `cargo clippy --all-targets -D warnings`,
  `cargo build --all-targets`, `adapter::driving::rest::tests`,
  `--bin bike_counter measurement_rollup`.

## Definition of done

- [x] Bounds upsert contains neither the `EXISTS` probe nor the fill `UPDATE`
- [x] Fill runs in the rollup job's backfill phase, once per deployment, guarded
      by `measurement_rollup_state.resolution_widths_filled` (V30)
- [x] Application layer decides via the port; SQL stays in the Postgres adapter
- [x] Rebuild path re-runs the fill (full backfill) and is documented + tested
- [x] API surface unchanged (`resolution_seconds` / `resolution`)
- [x] Adapter + service tests written; existing repository/rollup tests untouched
- [x] `cargo fmt --check`, `cargo clippy -D warnings`, `cargo build --all-targets`,
      REST tests and the measurement-rollup tests green locally
- [x] Plan file current

## Out of scope

- The clamping logic and the frontend labelling (verified in #70 / plan 183).
- Changing what `NULL` means for the API (`NULL` = unknown = no clamping).
- A dedicated admin/rebuild endpoint for the rollups (the rebuild remains
  "truncate + reset `backfilled`", as before this change).
- Regenerating `frontend/e2e/e2e-seed.sql`: V30 is applied by refinery on boot.

## Operational note

A rebuild is triggered by clearing `backfilled`, which re-runs this fill as part of the full backfill.
The operator-facing procedure (statement, when a `TRUNCATE` of the derived tables is also required, and
the verification queries) lives in the README under
[Rebuilding the rollups](../README.md#rebuilding-the-rollups); the readiness cache that used to hide
such a flip is fixed in plan 188.
