# 179 - Import history: 10-row default with the page size in the URL

Status: implemented

## Context

Issue [#62](https://github.com/xy8000/bike_counter/issues/62): selecting a data
source showed 50 import jobs at once, which buried the rest of the detail page,
and the page size was a hard-coded constant (`IMPORT_PAGE_SIZE = 50` in
`frontend/src/features/dataSources/api.ts`) that no link could express.

## Decisions

1. **The URL is the only state** (`?page_size=25&page=2`). It follows the
   operator's "shareable URLs" rule: a copied link restores the row window, and
   nothing is written to `localStorage`, cookies or the backend. The API's
   `limit`/`offset` contract is untouched, so there is no migration and no new
   field.
2. **`page` goes in the URL too.** Restoring only the size would still drop the
   reader on page 1, which is not a shareable view.
3. **Presets 10 / 25 / 50 / 100**, default 10. A size that is not a preset is
   still honoured and rendered as an extra `<option>` — a hand-edited or older
   link must not silently show the recipient something different, and the control
   has to reflect what is on screen.
4. **Clamp to the API bounds** (`1..=500`) and fall back to 10 for anything
   non-numeric, mirroring what `get_bff_data_source_imports` would do to the
   request anyway (`limit.clamp(1, 500)`), so the UI and the server can never
   disagree about what the user is looking at.
5. **Size changes replace, paging pushes.** Changing the size rewrites the
   current history entry (`replace`) so the back button does not walk through
   every size tried; Previous/Next push, so back/forward page through the list.
6. **A URL past the last page falls back to the last page** (replace), instead of
   rendering an empty table — shared links outlive the rows they point at once
   old runs are pruned.

## Implementation

- `frontend/src/features/dataSources/api.ts` — `IMPORT_PAGE_SIZE` 50 → 10,
  `IMPORT_PAGE_SIZE_OPTIONS`, `IMPORT_PAGE_SIZE_MIN/MAX`, `parsePageSizeParam`
  and `parsePageParam` (strict integer parsing, clamping, defaults).
- `frontend/src/features/dataSources/ImportHistory.tsx` — reads `page_size` and
  `page` via `useSearchParams` and derives `offset`; a "Rows per page" select in
  the section header; Previous/Next operate on the page number; the polling tick
  uses the URL-derived window; past-the-end fallback.
- Tests — `ImportHistory.test.tsx` now renders inside a `MemoryRouter`, covers
  the default, presets, deep links, non-preset sizes, clamping, garbage values,
  the past-the-end fallback, URL round-tripping and the absence of client-side
  persistence; `api.test.ts` covers both parsers (presets, whitespace, garbage,
  bounds).
- `frontend/e2e/data-sources.spec.ts` — the old "50 rows" expectation replaced by
  a ten-case Playwright group (default, paging + back/forward, size change,
  shared URL, last page, non-preset, invalid, clamped, past-the-end, no
  persistence). The seed already carries **55** import runs for Münster
  (`frontend/e2e/e2e-seed.sql`), so no fixture change is needed.

## Definition of done

- [x] Default page size is 10 (`IMPORT_PAGE_SIZE`)
- [x] "Rows per page" preset select (10/25/50/100) in the import-history header
- [x] `page_size` and `page` in the URL; size change resets to page 1 and replaces, paging pushes
- [x] Non-preset sizes honoured, invalid values fall back to 10, out-of-range clamped to 500
- [x] No `localStorage`/cookie/backend state — the diff is frontend + plan only
- [x] Unit tests for the component and both parsers
- [x] Playwright coverage for every option and the edge cases
- [ ] `make test-playwright` green (runs in CI's `e2e.yml`; no Docker daemon in this container)

## Out of scope

- Any server-side persistence, per-data-source sizes or a changed pagination model
- The API default (`DEFAULT_IMPORT_PAGE_LIMIT = 50`) — other consumers keep it
