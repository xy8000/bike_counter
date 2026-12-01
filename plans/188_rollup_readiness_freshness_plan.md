# 188 — Rollup readiness must not be cached forever

Status: merged as `67f367d` (#79)

## Problem

`measurement_rollup_state.backfilled` decides whether the analytics read the rollups or fall back
to the raw `measurements` table. The Postgres adapter cached it in an `AtomicBool` and, once the
cell was set, answered `true` for the rest of the process's life
(`backend/src/adapter/driven/postgres/measurement_repository.rs:37-53`).

That cache rests on an assumption the code states in its own comment: *"Once the one-time backfill
completes the flag only ever flips false -> true"*. Since #76 the opposite is also true — a rebuild
is expressed as `backfilled = FALSE`, and every full backfill re-runs the width fill. So:

- an operator who starts a rebuild gets the rollups rebuilt underneath a process that keeps reading
  them, because the truncated tables are what the cached `true` points at;
- an operator who marks an out-of-band backfill complete sees no effect until a restart;
- the same applies to the job itself, which reads the flag through the same port.

The asymmetry was visible in the schema: `resolution_widths_filled`, added by #76 to the same row, is
read from the database on every run precisely because it has to re-arm.

## Approach

The answer is cached, but no longer forever:

- `ReadinessCache` keeps one slot — the observed value plus the `Instant` it was observed at — and
  `get(now, ttl)` returns it only while it is younger than the TTL. A poisoned lock loses the entry,
  which is always safe because it can be recomputed.
- `PostgresMeasurementRepository` owns the cache and a `readiness_ttl` (5 s by default). `is_rollups_ready`
  consults the cache first, otherwise reads the row through the new `read_backfilled` and stores the
  observation.
- `mark_rollups_ready` writes through, so the process that completed a backfill switches to the
  rollups immediately instead of waiting for the next expiry.
- Observations are applied newest-wins: `store` refuses an observation older than the one it holds,
  because a read that started before the write-through can finish after it and would otherwise put
  `false` back for the rest of the window.

One behavioural consequence, stated because it is new: the old cache only ever stored `true`, so
`false` was re-read on every call. Caching `false` for the TTL means a replica that has just seen "not
ready" waits up to five seconds before noticing the other replica's completed backfill, and in that
window `run_if_due` may decide to run a full backfill itself. The job's `acquire` lock makes the second
run a no-op, so the cost is a skipped tick, not duplicated work.

Why a TTL rather than always reading: the steady state is the common case and it is exactly the case
the old cache was there for. Five seconds is short enough that a database-side change is honoured
"immediately" in human terms, and long enough that a stream of requests collapses to one query per
window. It is **not** single-flight: there is no lock around the miss path, so N concurrent requests
arriving right after an expiry each run the one-row `SELECT`. At this cost that is deliberate — the
same accepted trade-off the provider-health cache documents — and it is stated here so nobody mistakes
the TTL for a guarantee of one query. Zero would also be correct; the TTL is the knob, not the
correctness.

`readiness_ttl` is a field, not a constant read at the call site, so tests can build a repository with
`Duration::ZERO` and prove the read-through path without sleeping for five seconds.

## Verification

- `readiness_cache_tests` (no database): empty cache, fresh answer served, expiry in **both**
  directions (`true` and `false`), zero TTL, later store replaces the earlier one.
- `a_database_side_rebuild_is_noticed_once_the_cached_answer_expires` (Postgres, CI): marks the
  rollups ready, flips `backfilled` back to `FALSE` the way #76 defines a rebuild, asserts the fresh
  cached answer is still reported (that is the cache working as designed) and that a repository with a
  zero TTL observes the flip.
- Unchanged behaviour otherwise: `cargo test adapter::driving::rest::tests` 165 passed,
  `cargo test --bin bike_counter measurement_rollup` 26 passed, clippy `-D warnings` clean, fmt clean.

## Definition of done

- [x] no unbounded cache of `backfilled` anywhere
- [x] a flip in either direction becomes visible without a restart — proved on the **same**
      repository instance (1 s TTL, flip, wait, observe), which the first version of the test did not
- [x] the write-through is covered — directly by `a_later_store_replaces_the_earlier_one` and
      `an_older_observation_never_replaces_a_newer_one`, indirectly by the immediate `true` in the
      Postgres test
- [x] the field/struct comment no longer claims the flag is write-once
- [x] the TTL is a documented constant with its rationale

## Out of scope

- Documenting the rebuild procedure itself (issue #78)
- Choosing a different readiness signal — the row stays the source of truth
- Multi-replica cache coherence beyond the TTL (a replica converges within the TTL; no pub/sub)
