# 195 - Bike-Trends settings: reconciled resolution, explicit invalid pairs, draft-only Apply

Status: merged as `2a44d74` (#97)

Issue: #89. Follow-up to #74/#75 (resolution changer + source-width awareness).

## Problem

`high|mid|low` is a rank that each period re-interprets as a different bucket
width. Nothing reconciled the rank with a period change, the request path had no
validity gate (the backend clamped instead), and every dialog click wrote the
URL/cookie and refetched immediately, so Apply had no meaning.

## Behaviour

1. **Period change reconciles the level.** A stored level that the new period
   can serve is kept; otherwise the finest available level is chosen. A fixed
   period whose three slots are all finer than the source's native width is
   rendered as a disabled period button with the reason in its `title`.
2. **An impossible stored pair renders nothing.** An explicitly persisted
   (URL or cookie) `period x level` pair that the source cannot serve issues no
   graphs request: every resolution-driven card renders the empty state plus
   "No data available for this period with the selected resolution."
   (`data-testid="resolution-unavailable"`). The implicit default is **not**
   stored: when no level was persisted, the finest available level for the
   period is derived instead.
3. **The dialog is consistent.** A disabled level is never `aria-pressed`; the
   dialog seeds its draft with the period's effective (finest available) level
   and says when the saved level was unavailable; Apply is enabled exactly when
   the draft is a valid pair.
4. **Apply is the only write.** The dialog edits a local draft. Apply commits
   URL + cookie + refetch once. Cancel (new) and the X discard the draft. The
   exclude-new-stations switch stays app-global/immediate (it is not part of the
   persisted timeframe pair; changing it is independent of the charts).

## Architecture

- **Domain owns the period -> resolutions table.** `GraphTimeframe` exposes its
  three level slots (`ResolutionOption { level, resolution }`), the width of a
  `GraphResolution` and whether a slot is servable for a native width. The
  backend validates an explicit `resolution` token before aggregating and
  returns `DomainError::ResolutionUnavailable` (HTTP 409, body names the period
  and the supported tokens). An **absent** `resolution` keeps the clamp.
- **Capability payload.** Both page-shell DTOs carry `resolutions`:
  `period -> [{ level, token, available }]`, generated from the domain table
  filtered by `resolution_seconds`. The frontend renders the slots and their
  availability from it; only the display labels remain local.
- **Frontend one derived value.** `effectiveResolution(stored | null, ...)`
  returns the option views plus `{ level, granularity, valid }`. `valid=false`
  means "explicitly stored but unavailable": `graphLink` becomes `null` (no
  fetch) and the section bodies render the notice instead of the skeleton. The
  dialog uses the same helper for its draft.

## Layers touched

- `backend/src/core/domain/station_analytics/mod.rs` - period tables,
  availability, `DomainError::ResolutionUnavailable`.
- `backend/src/core/application/station_analytics/{graphs,service}.rs` -
  validation before `apply_resolution`; clamp only for absent tokens.
- `backend/src/adapter/driving/{bff/dto.rs,bff/handlers.rs,rest/handlers/mod.rs}`
  - capability field + 409 mapping.
- `frontend/src/features/stationDetail/resolution.ts` - slots, availability,
  effective resolution.
- `frontend/src/features/settings/{useTimeframeSettings,SettingsDialog,
  TimeframeSettingsControls}.tsx` - explicit-vs-derived level, draft + Apply +
  Cancel.
- `frontend/src/features/stationDetail/{sections.tsx,StationDetail.tsx}` and
  `stationsSummary/StationsSummary.tsx` - null link + notice.
- `frontend/e2e/{settings,resolution}.spec.ts` - rewritten for draft/Apply.

## Definition of done

- [x] Validity rule in one place (domain table + frontend reads capability payload)
- [x] Period change keeps an available level, else finest available (`day -> last_30_days`, `day -> week`, daily source)
- [x] Period with no available level is disabled with a title; clicking does not change the draft
- [x] Dialog never renders a disabled option with `aria-pressed="true"`; `SettingsDialog.test.tsx` rewritten
- [x] Impossible stored pair: zero `/graphs/` requests, notice on every card (detail + summary unit tests)
- [x] Notice on aggregate bar, weekday radar, hour radar, per-channel section, share pie
- [x] Draft-only dialog: no URL/cookie/network on period/range/resolution/compare changes; Apply writes once; Cancel/X discard
- [x] Backend rejects an explicit finer-than-native `resolution` with 409 (period + supported tokens); absent keeps the clamp
- [x] Page-shell payloads expose `resolutions`; OpenAPI test covers the field
- [x] `resolution.spec.ts`: impossible pair -> notice, no chart; coarse-channel disabled-period case
- [x] Existing unit/REST/service tests updated
- [x] Gates: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test adapter::driving::rest::tests`, Prettier, `tsc`, `npm run test:unit`
- [x] Playwright rewritten but not run locally (no Docker daemon); `e2e.yml` is the proof
