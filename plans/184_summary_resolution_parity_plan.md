# 184 - Summary resolution parity: the settings dialog knows the selection's width

Status: merged as `5c17ec2` (#75)

## Problem

Issue #73. `#183` (PR #74) taught the station-detail page to stop offering
resolutions the data cannot honour: the chart is clamped to the channel's native
width, the label comes from the response, and the settings dialog shows the
finer levels **disabled** with a hint. The multi-station summary page got only
half of it — the chart label derives from the response, but its settings dialog
still enables all three levels, because the summary shell payload carries no
native width for the dialog to disable anything with. The same control therefore
behaves differently depending on which page opens it.

## Current behaviour (before this change)

- `frontend/src/features/settings/SettingsDialog.tsx:62` builds the resolution
  buttons from `resolutionOptionViews(timeframe, from, to, nativeResolutionSeconds)`;
  its `nativeResolutionSeconds` defaults to `null` (`SettingsDialog.tsx:38`),
  which disables nothing.
- `frontend/src/features/stationDetail/StationDetail.tsx:269` feeds
  `page.resolution_seconds` into the dialog through
  `TimeframeSettingsControls`; `frontend/src/features/stationsSummary/StationsSummary.tsx:340`
  renders the same cluster without that prop, so the summary page falls back to
  "all levels available".
- `StationsSummaryPageDto`
  (`backend/src/adapter/driving/bff/dto.rs:764-773`) carries only `image_url`,
  `stations`, `last_update` and `_links`: there is no station-level width on the
  shell, and `stations_summary_page` in
  `backend/src/core/application/station_analytics/service.rs:680-692` computes
  no resolution at all (the bounds lookup happens again, per card, in
  `stations_summary_graphs_*`).

## Approach

1. **Carry the width on the summary shell.** `StationsSummaryPage`
   (`backend/src/core/domain/station_analytics/mod.rs:382`) gains
   `resolution_seconds: Option<i64>`; `StationsSummaryPageDto` exposes it as a
   nullable field next to the station list (flat JSON — the DTO has no
   `#[serde(flatten)]`, and the detail page's `StationIdentityDto` composition
   is untouched).
2. **Read it from the same place the graphs clamp uses.** The shell service
   method reuses `StationAnalyticsService::native_resolution_seconds`
   (`service.rs:107`), i.e. the rollup-maintained `measurement_channel_bounds`
   aggregate — never a scan of `measurements` on a request path. The station
   read and the channel read are done **once** and fed to both the station list
   and the width, instead of a second `find_in_bounds` round trip:
   `summary_stations_in_bounds` becomes a pure `summary_stations(stations,
   channels_by_station)` mapper and the flattened channel ids come from the
   existing `summary_group_ids` grouping helper.
3. **Scope.** The shell is bounds-scoped by design (`useStationsSummaryPage.ts`
   documents that toggling a map flag never re-fetches it), so the reported
   width is the coarsest across the stations the shell covers — the positioned
   stations inside the bounds, disabled ones included. That is a superset of the
   current selection: excluding the coarsest station keeps the control
   conservative (finer levels stay disabled) until the shell reloads, and can
   never offer a level the data cannot honour. Making it exclude-dependent would
   have required re-fetching the shell on every toggle, which contradicts that
   contract (see Out of scope).
4. **Frontend.** `StationsSummaryPage` (`frontend/src/features/stationsSummary/types.ts`)
   gains `resolution_seconds: number | null`, and `StationsSummary.tsx` passes
   `page.resolution_seconds` into `TimeframeSettingsControls` — the exact prop
   the detail page uses, so `resolutionOptionViews` / `nativeResolutionNote`
   render the same disabled buttons and hint. The URL/cookie persistence of the
   resolution level is unchanged (a disabled level is still shown and still
   reflects the persisted value; it simply cannot be selected).

## Verification

- Backend service test — `station_analytics` module: the shell reports the
  coarsest width for a mixed selection (hourly + daily station), narrows to the
  hourly width for a bounds window that only covers the hourly station, and
  reports `None` when no channel has a known width.
- Backend REST test — `adapter::driving::rest::tests`: the summary shell payload
  carries `resolution_seconds` (86 400 for an hourly + daily channel set) and
  `null` when unknown; the OpenAPI contract test asserts
  `StationsSummaryPageDto` documents the field (`schema_documents`).
- Frontend unit — `settings/SettingsDialog.test.tsx` (summary context: mixed
  selection disables `30 Min`/`Hour`, keeps `Day`, shows the same hint),
  `stationsSummary/StationsSummary.test.tsx` (the dialog opened from the summary
  page carries the shell's width) and `stationsSummary/api.test.ts` (the field
  is part of the page model).
- Playwright (CI only, Docker): `frontend/e2e/resolution.spec.ts` gains the
  summary case — a selection containing the daily-only seeded `Neutor` and the
  900 s `Bismarckallee` reports `day` from the summary graphs API, labels the
  chart `1-day buckets · source provides daily values`, draws date ticks (polled,
  not sampled once) and disables `30 Min`/`Hour` while keeping `Day`.

## Definition of done

- [x] `StationsSummaryPage` / `StationsSummaryPageDto` carry the nullable
      `resolution_seconds`
- [x] The width comes from `native_resolution_seconds` (bounds aggregate), one
      station + channel read per shell request, no `measurements` scan
- [x] The summary settings dialog disables finer levels with the detail page's
      hint; level persistence semantics unchanged
- [x] OpenAPI documents the field (contract test via `schema_documents`)
- [x] Backend service + REST tests, frontend unit tests green
- [x] Playwright summary case added (runs in CI)
- [x] `cargo fmt --check`, `cargo clippy -D warnings`, REST tests,
      `station_analytics` tests, Prettier, `tsc --noEmit` and frontend unit
      coverage green

## Out of scope

- The detail page behaviour (shipped in `004e8ca`).
- Making the shell exclude-dependent (and re-fetching it on every map toggle).
  The shell would then stop being a pure function of the bounds; the
  conservative bounds-wide width is the deliberate trade-off.
- Changing what the analytics sum or the clamp rule; per-station resolution
  badges.
