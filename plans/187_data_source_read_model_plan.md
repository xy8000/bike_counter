# 187 - Data-source read model: compute the aggregates after the import, not per request

Status: merged as `1f6a8cf` (#82)

## Problem

Issue #67 reports two symptoms of one cause: the data-source detail page shows
skeletons for seconds and then everything appears at once, and the per-source
numbers it shows are recomputed on every request although they only change after
an import.

Measured in the code before this change:

- `frontend/src/features/dataSources/DataSourceDetail.tsx:62` issues **one**
  `fetchDataSourceDetail(id)` and gates the whole page on it; the map
  (`:168`) and `ImportHistory` (`:228`) are mounted inside `DetailContent`,
  which only renders once `detail` arrived (`:134-138`). The import table has
  its own endpoint (`ImportHistory.tsx:40`) but its request cannot even start
  until the aggregate payload resolves.
- `backend/src/core/application/data_source_analytics_service.rs:88-159`
  (`detail`) walks ~8 sequential query rounds per request on one blocking
  thread: the data-source row, every counting station of the source (full
  rows, for a count and the map), every channel id only to take `.len()`, one
  `EXISTS` per **local month** of the current year (up to twelve), the newest
  import run, two `count_since` probes, plus the logo lookup in the handler
  (`bff/handlers.rs:1263-1271`). Up to ~18 round trips, bounded only by the
  15 s BFF timeout.

None of that data changes between imports: stations and channels are written by
the import path only (`data_import_service.rs:339-382` is the only writer of
`ChannelRepository::save/update`; `ChannelService` is read-only), the coverage
probes are facts about already-imported measurements, and the last-run facts are
fixed when the run finishes.

## Approach

Ordered as the issue argues: render first, then take the aggregates off the
request path.

### 1. Each section loads and fails on its own

`GET /api/bff/data-sources/{id}` keeps the aggregates (counts, bounds, badges,
last run) but **no longer carries `stations`**; the map gets its own endpoint
`GET /api/bff/data-sources/{id}/stations`. `DataSourceDetail.tsx` mounts three
independent sections — map, statistics, import history — each with its own
request and its own loading/error state, so the map paints as soon as its small
payload arrives while the aggregates are still in flight. The import history is
mounted outside the `detail` gate (its request now starts in parallel).

`stations` moved instead of being duplicated because the issue's acceptance bar
is "a detail request issues ≤ 2 queries"; keeping the station listing on the
detail payload would have kept a third query for data the page no longer reads
from it. The BFF is internal and the SPA is its only consumer, so the consumer
is migrated in this PR (the station item shape — `StationMapDto` — is
unchanged). `frontend/src/lib/apiUrl.ts` gains the two new path patterns.

### 2. Aggregates are computed once, at the end of the import job

The detail page numbers become a read model: one row per data source in the new
table `data_source_analytics` (`V31__add_data_source_analytics_read_model.sql`,
plus `V32__add_data_source_analytics_invalidation_time.sql` for
`invalidated_at`).

- **Domain**: `core/domain/data_source_analytics/read_model.rs` holds
  `DataSourceAnalyticsSnapshot` (the numbers, the run they were computed from,
  `computed_at`, `stale`) and `repository_port.rs` holds
  `DataSourceAnalyticsSnapshotStore` (`find` / `upsert` / `mark_stale`) plus the
  driving port `DataSourceAnalyticsReadModelPort` (`preload` / `invalidate`)
  used by the job.
- **Application**: `DataSourceAnalyticsService` implements both. `preload(id,
  run_id)` recomputes the snapshot with the *same* code the request path used
  to run (`compute_snapshot`) and upserts it; it is a no-op when the stored row
  already was computed from that run and is fresh, which makes it idempotent
  per run. `detail(id)` reads the row and hydrates the payload from it; with no
  row, a stale row, or a row that cannot be written it computes once, stores,
  and serves (the self-healing fallback — never worse than today).
- **Job**: `DataSourceUpdateService::update_one_source` calls `preload` in its
  success arm, **after** `finish_with_facts` and the measurement bounds update,
  so the row carries the final counters; a preload failure is logged and does
  not fail the run (same policy as the rollup refresh). The failure and
  cancellation arms call `invalidate`, which marks the stored row `stale` and
  keeps the last good numbers until the next read recomputes them.
- **Layering**: the job only decides *when*; the store port exposes *what*; the
  Postgres adapter (`data_source_analytics_repository.rs`) owns the SQL.
- **Ordered writes**: the job preloads after finalizing a run, while the
  on-demand fallback may still be computing from the same run's earlier state
  and can arrive last. The upsert is therefore guarded with
  `WHERE data_source_analytics.computed_at <= EXCLUDED.computed_at`, so the
  newer computation wins regardless of the write order. `mark_stale` records
  `invalidated_at = now()`, and the upsert only clears `stale` when its own
  `computed_at` is newer than that instant — an older fallback write cannot
  clear an invalidation that happened after it computed.
- **Status CHECK**: `last_import_status` is constrained to
  `RUNNING | FINISHED | FAILED` (`V31`), so an unexpected value fails the write
  instead of turning into a 400 when the detail page parses it.

Why a table and not `data_source_persistent_state` (JSON blob) or columns on
`data_sources`: the fields are typed and validated (counts, timestamps, flags),
`stale` is a first-class invariant, the row has exactly one writer, and the
key-value store would freeze the shape into JSON that nothing validates while
`data_sources` is the provider configuration — not an analytics cache — and a
wide nullable block there would be carried by every provider read.

### 3. Honest staleness

The row stores the newest import run it was computed from and `computed_at`.
Two time-dependent badges are **not** frozen as booleans:

- `has_historical` / `has_real_time` are derived at read time from the stored
  `first_data_at` / `last_data_at` and `now`, exactly as before.
- `has_full_current_year` is stored with `coverage_checked_until` (the end of
  the local month current at computation time). Once that instant passes the
  answer is **not** a negative: the badge says "not checked since <month>"
  instead of "No full current year coverage" (a snapshot from 30 November must
  not claim on 1 December that December has no data). The payload is tri-state
  end to end: `has_full_current_year: Option<bool>` (`None` = not checked any
  more, `Some(true)`/`Some(false)` = a genuine answer within the checked month)
  plus `coverage_checked_until` for the label. `Option<bool>` was chosen over a
  `coverage_status` enum because it changes the least: the stored column, the
  domain snapshot and the existing `true`/`false` JSON stay, only the DTO field
  becomes nullable and one `coverage_checked_until` field is exposed — an enum
  would add a new type to the domain, the DTO and the frontend for the same
  three states.

Invalidation: a failed or cancelled import marks the row stale; since the import
path is the only writer of stations/channels, a changed channel set always ends
in either a preload (success) or a stale mark (failure/cancel), so no separate
channel hook is needed.

### 4. Polling stays live and cheap

`GET /api/bff/data-sources/{id}/status` returns the newest run plus its live
warning/error counters (three indexed lookups). The page polls *that* every 5 s
while a run is active — the 5 s refresh is preserved — and refetches the
aggregates and the stations when the run ends, so the new numbers appear
without a manual reload. Polling the aggregate payload (or re-running the
preload) is what made a running import hammer the database before.

The refresh is a convergence, not a one-shot: the job finalizes the run
*before* it preloads the snapshot, so the first poll after `FINISHED` can still
refetch the previous numbers. `DataSourceDetail.tsx` therefore counts the run as
handled only when `detail.data.last_import.started_at` equals the polled run's
`started_at`, and keeps the status poll alive until then; a bounded per-run
attempt counter (3) stops a permanently failing detail request from looping.

### Explicitly: what did and did not get faster

Measured in the code (no Docker daemon here, so these are statement counts, not
timings; the e2e spec proves the *staging*, not the latency):

| Path | Before | After |
|---|---|---|
| `GET .../data-sources/{id}` | data source + station rows + all channel ids + 1 `EXISTS` per month + newest run + 2 message counts + logo (up to ~18 round trips, `measurements` touched) | data source + read-model row + logo (≤ 3 lookups, no `measurements` access) |
| `GET .../data-sources/{id}/stations` | did not exist (the rows were in the payload) | one indexed station lookup, independent of the aggregates |
| `GET .../data-sources/{id}/status` (poll) | the **full** detail payload every 5 s (`DataSourceDetail.tsx:77-94` before) | newest run + 2 counts, 3 indexed lookups |
| `GET .../data-sources/{id}/imports` | already its own request, but its effect could not start until the detail resolved | same request, now issued in parallel |
| First view of a never-preloaded source | the full computation | the same computation **once**, then stored |
| Channel count inside the computation | every channel id materialised for `.len()` | one `COUNT(*)` join (`ChannelRepository::count_by_data_source_id`) |

What did **not** get faster: the one-time computation itself. A brand-new or
never-imported source still pays the old cost on its first page view — by
design, so the fallback is never worse than before; every later view and the
polling loop are cheap. The import job now pays it once per source per run
(off the request path). The list page's N+1 is untouched (see Out of scope).

The numbers themselves are unchanged for the same data: the stored snapshot is
produced by the very code that served the request before (`compute_snapshot`),
and `the_stored_snapshot_serves_the_same_numbers_as_the_on_demand_path`
compares the on-demand and the stored path field by field. No view state (page
size, filters, resolution) is persisted — the page size stays a URL parameter
(`frontend/src/features/dataSources/api.ts:32-46`).

### Deliberate contract change

`BffDataSourceDetailDto` no longer carries `stations`; the station list moved to
`BffDataSourceStationsDto` (`GET .../stations`) with the same `StationMapDto`
item shape. This is what makes the ≤ 3-query detail possible (keeping the list
would have retained a third query for data the page no longer reads from it).
The BFF is internal and the SPA is its only consumer; the consumer is migrated
in this PR (`frontend/src/features/dataSources/api.ts`,
`DataSourceDetail.tsx`) and the OpenAPI document is regenerated from the same
handlers.

## Verification

- Application (`data_source_analytics_service.rs` tests, no Docker):
  - `the_stored_snapshot_serves_the_same_numbers_as_the_on_demand_path` — the
    fallback stores once, the second read serves the row without touching the
    station repository again, and every payload field matches.
  - `a_stale_row_is_recomputed_and_replaces_the_snapshot` — `invalidate` keeps
    the numbers and only flips `stale`; the next read recomputes and clears it.
  - `a_failed_store_write_still_serves_the_computed_payload`.
  - `preload_is_idempotent_per_run` — the second preload for the same run does
    not recompute; the row names the run it came from.
  - `preload_recomputes_a_row_stored_while_the_run_was_still_running` — a
    snapshot the fallback wrote mid-run (its `last_import` still `RUNNING`) is
    not mistaken for the run's final numbers.
  - `stations_returns_the_name_and_rows_of_the_source`,
    `stations_of_an_unknown_source_is_not_found`,
    `last_import_reports_the_run_and_its_live_counters` (does not touch the
    aggregates), `last_import_of_a_never_imported_source_is_none`,
    `the_month_end_of_the_coverage_claim_is_the_end_of_the_local_month`.
- Job (`data_source_update_service.rs` tests, no Docker):
  - `a_successful_source_run_preloads_its_finalized_run` (the preload names the
    run the job just finalized, and the run is finished before it is preloaded),
  - `a_failed_source_run_invalidates_without_preloading`,
  - `a_cancelled_source_run_invalidates_without_preloading`,
  - `a_failing_preload_does_not_fail_the_successful_run`.
- Postgres adapter (`data_source_analytics_repository.rs`, **CI only**, Docker):
  `the_snapshot_round_trips_through_the_upsert`,
  `a_late_fallback_does_not_overwrite_a_newer_preload` (the newer
  `computed_at` wins even when the fallback writes last),
  `a_preload_after_an_invalidation_clears_stale`,
  `an_older_fallback_does_not_clear_a_newer_invalidation` (the sibling stale
  hole), `a_failed_import_does_not_overwrite_the_last_good_row`,
  `marking_a_missing_row_stale_is_a_no_op`,
  `deleting_a_data_source_cascades_to_its_snapshot`,
  `a_source_has_no_snapshot_before_it_was_computed`.
- REST/BFF (`adapter::driving::rest::tests`):
  `data_source_detail_returns_badge_flags_and_the_computation_time` (no
  `stations`, `aggregates_computed_at` present),
  `data_source_stations_returns_the_map_markers`,
  `data_source_status_returns_the_newest_run`, both 404 paths, and
  `the_data_source_sections_are_live_and_not_stored`; the OpenAPI test lists the
  two new paths and schemas.
- Frontend (`DataSourceDetail.test.tsx`, deferred promises):
  `paints the map while the aggregate payload is still pending`,
  `requests the import history without waiting for the detail payload`,
  `shows the aggregate skeleton only, while every section is pending`,
  `renders the loaded detail with its badges, cards and the "as of" label`,
  `keeps the map and the import table when only the detail request fails`,
  `shows an inline error for the map when only the stations request fails`,
  `polls the status endpoint and refreshes the aggregates when the run
  finishes` (one detail refetch + one stations refetch after the run ends, not
  one per tick), `keeps polling until the refreshed payload carries the
  finished run` (the first two refetches still answer with the old run, the
  third shows the new numbers), `stops refreshing after a few attempts when the
  payload never converges` (the bounded attempt counter), and the failed-detail
  test asserts the static logo placeholder instead of a forever-pulsing
  skeleton. `ImportStatus.test.tsx` also covers the "not checked since …"
  badge; `api.test.ts` covers the two new fetchers; `apiUrl.test.ts` the two
  new allowlisted paths.
- Playwright (`frontend/e2e/data-sources.spec.ts`):
  `the map and the import table render before the aggregate payload resolves` —
  the detail route is held open via route interception until the map markers and
  the first import row are asserted, then released and the stat cards checked.

### Gate results (run here)

- `cargo fmt --check` — clean.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `cargo build --all-targets` — ok.
- `cargo test --bin bike_counter adapter::driving::rest::tests` — 170 passed.
- `cargo test --bin bike_counter data_source` — 142 passed; the 18 failures are
  every `adapter::driven::postgres::*` test (including the 3 new write-order
  tests), each failing on the absent Docker socket
  (`SocketNotFoundError("/var/run/docker.sock")`) at container start —
  verified programmatically: no non-Postgres test failed.
- `prettier --check src e2e`, `tsc --noEmit`, `npm run test:unit` — clean; 701
  tests passed (the three new detail/badge tests included).
- Not run here (no Docker / no full stack): the adapter tests, the full
  `cargo test --bin bike_counter` matrix, `make coverage`, and
  `make test-playwright` — see "what only CI can verify" in the PR summary.

## Definition of done

- [x] Map and import table render without waiting for the aggregate payload
- [x] Detail endpoint reads the stored row (≤ 2 queries + logo, no month probe)
- [x] Preload runs at the end of every successful data-source run, after the run
      is finalized; failure/cancel only invalidates
- [x] Missing/stale row recomputes once, stores and serves
- [x] Read model carries the run it came from and `computed_at`
- [x] Snapshot writes are ordered by `computed_at`, and an invalidation survives
      a fallback computed before it (`invalidated_at`)
- [x] The coverage badge is tri-state (`Option<bool>` + `coverage_checked_until`)
- [x] The page converges on the finalized payload with a bounded retry count
- [x] Polling uses the cheap status endpoint and still refreshes every 5 s
- [x] Layering: application decides, port exposes, Postgres adapter owns SQL
- [x] Same numbers as before (equivalence test)
- [x] Tests from "Verification" written and green locally where Docker is not
      required
- [x] Docs (`README.md`, this plan) and OpenAPI updated

## Out of scope

- The N+1 in `DataSourceAnalyticsService::overview` (three queries per source):
  same shape, different blast radius, left for a follow-up.
- The station/summary read models behind the global map and sidebar.
- Import throughput and provider-side fetch time.
- Persisting any view preference (page size, filters, resolution) — the URL
  stays the single source of truth.
- Regenerating `frontend/e2e/e2e-seed.sql`: V31 and V32 are applied by refinery
  on boot.

## Ordering: which write wins

`data_source_analytics` has two writers — the import job's `preload` and the on-demand fallback a page
view triggers when no current row exists — and they can interleave. The upsert therefore carries two
conditions:

- `WHERE data_source_analytics.computed_at <= EXCLUDED.computed_at` — an older computation never
  replaces a newer row, whichever arrives last;
- `stale = EXCLUDED.stale OR (invalidated_at IS NOT NULL AND invalidated_at >= EXCLUDED.computed_at)` —
  an invalidation (failed or cancelled import, V32) survives any write that was computed *before* it,
  and is cleared only by a computation at least as new. The first version of this expression used `AND`,
  which made the marker un-settable by any write carrying `stale = false`; the Postgres test
  `an_older_fallback_does_not_clear_a_newer_invalidation` caught it in CI.

Both comparisons mix clocks: `computed_at` comes from the application, `invalidated_at` from
`now()` in Postgres. On one host that is the same clock; across hosts with skew the ordering can be off
by that skew. Acceptable for an invalidation marker (the next import repairs the row), and stated here
so nobody assumes it is a Lamport clock.

