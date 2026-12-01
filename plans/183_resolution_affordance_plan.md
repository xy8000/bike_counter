# 183 - Resolution affordance: label the buckets the data actually has

Status: merged as `f9ee258` (#74)

## Problem

A source that only delivers **daily** values advertises "This week · 1-hour
buckets" and then draws one bar per day, all at `00:00`. The chart is not wrong
— the analytics sum daily rows into hourly windows and emit only the non-empty
`00:00` window per day. The label and the resolution control are the problem:
both are derived from the level the user picked, never from the granularity the
data actually supports, and the API does not report what it bucketed by.

## Current behaviour (before this change)

- `frontend/src/features/stationDetail/resolution.ts:28-57` — the resolution
  control offers three fixed levels per timeframe (`Day` / `Hour` / `Day` for
  the week), independent of the data; the default is the middle level
  (`DEFAULT_RESOLUTION` at `resolution.ts:13`), i.e. `hour` for the week.
- `frontend/src/features/settings/SettingsDialog.tsx:118` renders that list as
  plain buttons, so a daily-only station still shows — and preselects — an
  hourly option.
- `frontend/src/features/stationDetail/timeframes.ts:132` bakes the literal
  `'1-hour buckets'` into the week config; `granularitySubtitle`
  (`timeframes.ts:262`) is only ever fed the requested granularity, and the
  subtitle is rendered by `sections.tsx` from that config.
- `weekdayAxis` (`timeframes.ts:65-71`) always appends the time of day, so a
  daily series renders `Mo 00:00`, `Di 00:00`, …
- `PeriodGraphsDto` (`backend/src/adapter/driving/bff/dto.rs:504-517`) has no
  resolution field, and `StationDetailPage`/`ChannelBounds` carry no native
  resolution: the native width exists only per measurement row
  (`measurements.resolution_seconds`, migration V14:24), and
  `measurement_channel_bounds` stored only first/last timestamps (V25:15-19).

## Approach

1. **Persist the native resolution per channel.** Migration
   `V29__add_channel_bounds_resolution.sql` adds a nullable
   `resolution_seconds BIGINT` to `measurement_channel_bounds`. The existing
   rollup job (`PostgresMeasurementRepository::refresh_rollups`) fills it with
   `MAX(measurements.resolution_seconds)` per channel and merges with
   `GREATEST`, so the stored value is the coarsest width of the channel's rows
   and `NULL` only when the channel has no rows. A second, guarded `UPDATE`
   fills channels the incremental range did not touch from the already-built
   `measurement_daily` rollup (upgrade path), so no request path ever scans
   `measurements`. That upgrade fill has since moved out of the upsert into the
   rollup job's backfill phase — see
   [plan 185](185_resolution_width_fill_layering_plan.md); the upsert is a pure
   `INSERT … ON CONFLICT DO UPDATE`.
2. **Read it cheaply.** `ChannelBounds` gains `resolution_seconds`;
   `MeasurementRepository::channel_bounds` reads it from the bounds table (the
   cold-start raw fallback reports `None`, keeping today's behaviour). The
   station-detail service takes the coarsest (`MAX`) value across the station's
   channels, and the summary graphs take it across the selected stations'
   channels.
3. **Clamp, never reject.** `graphs::clamp_to_native` widens a window's bucket
   granularity to the native one when the requested/derived bucket is finer
   (only for known native widths). Old `resolution=high` links keep working and
   are served at the native width.
4. **Report it.** `PeriodGraphs`/`SummaryPeriodGraphs` carry the effective
   `resolution: GraphResolution` token (the same `15m … quarter` tokens the API
   accepts; `null` when the effective width has no token). `StationDetailPage`
   carries station-level `resolution_seconds`. The DTOs (and therefore the
   OpenAPI schema, which derives from them) expose `resolution` /
   `resolution_seconds`.
5. **Label from the response.** `StationDetail`/`StationsSummary` build the
   chart config from `graphs.resolution` instead of the requested level, and
   append a readable hint (`1-day buckets · source provides daily values`) when
   the response had to clamp. The week axis therefore switches to the date axis
   for day buckets (no more `Mo 00:00`).
6. **Make the control honest.** `SettingsDialog` receives the station's native
   resolution and disables the levels finer than it, keeping them visible, with
   a hint. URL/cookie persistence semantics are unchanged.

## Verification

- `stationDetail/timeframes.test.ts` — subtitle + week axis for a day bucket,
  clamping hint helper.
- `stationDetail/resolution.test.ts` — level filtering (`disabled`) and
  granularity clamping.
- `settings/SettingsDialog.test.tsx` — disabled finer levels + hint.
- `stationDetail/StationDetail.test.tsx` — the chart subtitle follows the
  response resolution.
- Backend `adapter::driving::rest::tests` — detail payload reports
  `resolution_seconds`; graphs DTO reports the effective `resolution`; a finer
  request clamps to the native width; a station with no known resolution keeps
  today's behaviour (nullable field, no clamping).
- Playwright (CI only, Docker): a daily-only seeded station renders
  `1-day buckets` with date labels on "This week", an hourly station still
  renders `1-hour buckets`, and `resolution=high` on the daily station shows the
  clamped label plus the hint.

## Definition of done

- [x] Native resolution persisted per channel on `measurement_channel_bounds`
      (migration + rollup job), no `measurements` scan on a request path
- [x] Station-detail payload exposes station-level `resolution_seconds`
- [x] Graphs payloads expose the effective `resolution` token
- [x] Requested-finer-than-native requests are clamped, never rejected
- [x] Chart subtitle + axis formatter derive from the response resolution
- [x] Clamped charts show a readable "source provides …" hint
- [x] Settings dialog disables (does not hide) finer levels, with a hint
- [x] Summary page labels from the coarsest selected resolution (response-driven)
- [x] Frontend unit tests (`timeframes`, `resolution`, `SettingsDialog`,
      `StationDetail`) pass under `npm run test:unit:coverage`
- [x] Backend REST tests cover the DTO field, the clamp rule and the unknown
      native resolution
- [x] Playwright spec + daily-only fixture station added (runs in CI)
- [x] `cargo fmt --check`, `cargo clippy -D warnings`, `cargo build --all-targets`,
      REST tests, Prettier, `tsc --noEmit` and frontend unit coverage green

## Out of scope

- Changing what the analytics sum (the totals are correct; only the bucket
  label/affordance changes).
- Provider-side resolution upgrades and per-channel chart affordances.
- Deriving the bounds value in the migration (the one-time backfill stays in
  the rollup job, so startup never blocks on a history scan).
- A separate "mixed resolutions" summary badge — the summary label uses the
  coarsest selected station, as decided for the issue.
