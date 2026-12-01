# 192 — Release v0.0.13

Status: released — merged as `3867956` (#87), tag `v0.0.13` pushed, images and
GitHub release published 2026-12-01T19:57:34Z

## Scope

A patch release. Ten merged PRs since `v0.0.12` (`7be8692`): four correctness fixes, three
architecture/performance changes, one feature, one documentation runbook, one Sonar cleanup. No
breaking API change for the public `/api/v1` surface; one BFF contract change that only the SPA
consumes.

## What is in it

| PR | Plan | What it does |
| --- | --- | --- |
| #71 | 182 | Cancelled and abandoned imports no longer count as `FINISHED`, so "average import duration" only measures successful runs |
| #74 | 183 | Chart buckets are clamped to the source's native width; a daily source can no longer be labelled "1-hour buckets" |
| #75 | 184 | The multi-station summary's settings dialog knows the selection's native width and disables impossible levels, like the detail page already did |
| #76 | 185 | The one-time resolution-width fill moved out of the Postgres bounds upsert into the rollup job's backfill phase (V30) |
| #79 | 188 | The cached rollup-readiness answer expires after 5 s instead of lasting for the process's lifetime — a rebuild is visible without a restart |
| #81 | 186 | Database storage footprint in the header info dialog: total, biggest tables, heap/index split, row estimate, dead tuples, last autovacuum |
| #82 | 187 | Per-data-source aggregates became a stored read model, computed once after each import (V31, V32); the page renders map, aggregates and history independently |
| #80 | 189 | README runbook for rebuilding the rollups, including the three silent traps |
| #85 | 190 | `RestApiAdapter::new` takes one `RestServices` bundle; `AppState` is that bundle (no duplicated field list), `too_many_arguments` gone |
| #86 | 191 | Seven SonarCloud findings fixed; the four `docker:S8431` stay (`repo:tag@sha256:…` is deliberate) |

Migrations in this release: **V30** (`measurement_rollup_state.resolution_widths_filled`),
**V31** (`data_source_analytics`), **V32** (`data_source_analytics.invalidated_at`). All are additive
DDL with defaults or new tables — no data is rewritten on startup, and the one-time fills run in the
jobs.

## Operator-visible behaviour changes

- **Rollup readiness** is no longer cached for the life of the process: flipping
  `measurement_rollup_state.backfilled` in either direction is honoured within ~5 s.
- **Rebuild procedure** is documented in the README ("Rebuilding the rollups"). Two things bite:
  clear the flag *before* truncating the derived tables (otherwise the API serves zeros until the
  cache expires), and after an **interrupted** backfill truncate `measurement_channel_bounds` too —
  the retry derives its range from that table and would otherwise declare a partial rollup ready.
- **BFF contract**: `GET /api/bff/data-sources/{id}` no longer carries `stations`; it moved to
  `/api/bff/data-sources/{id}/stations`, and the payload gained `aggregates_computed_at`. `/api/bff`
  is documented as "used by the web app only"; the SPA is migrated.
- **New read-only endpoint** `GET /api/bff/storage` (raw bytes) and `GET /api/bff/data-sources/{id}/status`.

## Version bump

`backend/Cargo.toml` + `backend/Cargo.lock` (first-party entry only), `frontend/package.json` +
`package-lock.json` (top-level fields), `docker-compose.yml` (both image tags), `README.md` (image
names, release prose), the `VersionDto` example in `adapter/driving/bff/dto.rs`, and the doc block of
`.github/workflows/release.yml`.

## Verification

- Local gates: `cargo build --all-targets`, `cargo fmt --check`, clippy `-D warnings`,
  `adapter::driving::rest::tests`, `./scripts/audit.sh`, `actionlint .github/workflows/*.yml`.
- CI: the release-prep PR must be fully green (Sonar, backend coverage, frontend coverage, Playwright)
  before it merges; `main`'s run for the merge commit must be green before the tag is pushed.
- The tag is created **annotated and signed** from the merged `main` and is not pushed until
  instructed; pushing it is what publishes the images and the GitHub release.

## Definition of done

- [x] every version string says `0.0.13`
- [x] plans 182–191 say merged, with their squash SHAs
- [x] the release-prep PR is green and merged
- [x] `main`'s CI for the merge commit is green
- [x] annotated, signed tag `v0.0.13` exists locally
- [x] tag pushed — release run `46704573158` green (audit gate, both images, GitHub release)

## Published artifacts (registry digests, resolved after the run)

| Image | `0.0.13` | `latest` | Archs |
| --- | --- | --- | --- |
| `xy8000/bike-counter-backend` | `sha256:e02d69f5d51b1619b6dceaa44e4e554605d0916190eab90b145dd5ca58e4a4f9` | same | amd64, arm64 |
| `xy8000/bike-counter-frontend` | `sha256:68816544afa6afc8b647cf4682de54463fe9feb1fae053b13401578409104265` | same | amd64, arm64 |

Checked with `verify-image-digests.py` against the Docker Hub registry API: tag and `latest` resolve to the
same manifest index in both cases, so a `docker pull …:latest` and `docker pull …:0.0.13` are the same bits.
Release: https://github.com/xy8000/bike_counter/releases/tag/v0.0.13

## Out of scope

- Any code change beyond version strings and plan status lines
- The four `docker:S8431` Sonar findings (wontfix, see plan 180/191)
- `#84`'s Sonar token issue: marking those four "won't fix" needs an operator token
