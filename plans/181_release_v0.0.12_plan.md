# 181 - Release v0.0.12 to GitHub and Docker Hub

Status: released — v0.0.12 merged as `7be8692`, tag pushed, images and GitHub
release published 2026-11-29T19:48:32Z.

## Problem

Twelve commits have landed on `main` since `v0.0.11` and are unreleased. Nothing
in the delta changes the schema, the config format or the HTTP surface, so this
is a **patch** release: `v0.0.12`.

## Delta (v0.0.11 -> `main`, 12 commits)

- [plan 176](176_bff_url_allowlist_plan.md) — the frontend builds every BFF card
  request locally from the station id instead of following the response's
  `_links`, and the BFF request URLs are allowlisted (the CSRF/SSRF findings).
  The re-reported S8476/S5144 flow is recorded as an analyzer limitation.
- [plan 177](177_eco_counter_standalone_daily_series_plan.md) — Eco-Counter's
  daily series moved out of the `chartData` field into a standalone Flight
  record (`4d:[{…}]`), which made Hessen Mobil and Düsseldorf report the whole
  site as `InvalidData`. `chart_entries` now finds the series by shape and
  `entry_rank` picks the bike series instead of the direction split (#59).
- [plan 178](178_ci_gate_enforcement_plan.md) — the two documented gates that no
  workflow ran are now enforced: `audit.yml` (`scripts/audit.sh` on
  dependency-affecting paths + weekly) and `e2e.yml` (Playwright against the real
  Compose stack, nightly + stack-touching PRs), and `release.yml` refuses to
  publish while the audit is red (#61).
- [plan 179](179_import_history_page_size_plan.md) — the import history starts at
  **10** rows instead of 50, the page size is selectable (10/25/50/100) and lives
  in the URL (`?page_size=25&page=2`) so views are shareable; no persistence
  anywhere (#63).
- [plan 180](180_dependency_refresh_plan.md) — dependency refresh: 134 Rust
  packages, 14 direct requirements raised (incl. `tower-http` 0.7), all 18 npm
  packages to latest (incl. `jest-dom` 8, `jsdom` 31), every pinned GitHub Action
  moved to its latest release SHA, container bases re-pinned as
  `tag@digest` (`rust:1-alpine`, `alpine:3.24`, `node:26-alpine`,
  `nginx:1.31-alpine`), garage v2.6.0, Node 26 (#64).

No migration files changed (`git diff --name-only v0.0.11..HEAD --
backend/migrations` is empty), and `config.toml.example` is untouched.

## Approach

Follow the v0.0.1 .. v0.0.11 flow ([plan 175](175_release_v0.0.11_plan.md)). The
release infrastructure is version-agnostic: `release.yml` derives the `0.0.12` +
`latest` tags from the pushed `v0.0.12` tag, so only the version strings and the
pinned image tags change.

### 1. Version bump `0.0.11` -> `0.0.12`

- `backend/Cargo.toml` — `[package] version`
- `backend/Cargo.lock` — the `bike_counter` package entry only
- `frontend/package.json` — `version`
- `frontend/package-lock.json` — the two top-level `version` fields
- `docker-compose.yml` — both pinned image tags
- `README.md` — the pinned image names and the release-tag prose
- `backend/src/adapter/driving/bff/dto.rs` — the `VersionDto` OpenAPI example
  (doc only; the endpoint serves `CARGO_PKG_VERSION`)
- `.github/workflows/release.yml` — the doc-comment examples

`frontend/src/lib/bff.test.ts` keeps its `0.0.11` fixture: it mocks an arbitrary
`/api/bff/version` response and has never tracked the release version.

### 2. Upgrade notes (operator-visible)

No configuration change and no schema migration.

- **New base images**: the backend builds on `rust:1-alpine` / runs on
  `alpine:3.24`; the frontend builds on **`node:26-alpine`** and serves from
  `nginx:1.31-alpine`. Node 26 also becomes the dev/CI runtime (`.nvmrc`).
- **garage v2.4.1 -> v2.6.0** in `docker-compose.yml`: the asset-storage service
  is newer, the config format is unchanged.
- **Eco-Counter sources** (Hessen Mobil, Düsseldorf, Köln) import again after the
  Flight-record fix.
- **Data-source detail page** shows 10 import jobs per page by default; the page
  size is part of the URL.
- **Release gate**: a tag can no longer publish images while `cargo audit` is
  red.

### 3. Gates

- `cargo fmt --check`, `cargo clippy --all-targets -D warnings`, `cargo build
  --all-targets` — green
- `cargo test … adapter::driving::rest::tests` (158) and `scripts/audit.sh` — green
- `npm run format:check`, `tsc --noEmit`, `npm run test:unit:coverage` (668 tests,
  ≥ 80 % thresholds) — green
- `actionlint` on all four workflows — green
- `make test-playwright` — runs in CI's `e2e.yml`; no Docker daemon here

### 4. Cut the release

- Merge the prep PR into `main` (protected branch).
- From the merged `main`: `git tag -a v0.0.12 <merged commit> -m "Bike-Counter
  0.0.12"` and `git push origin v0.0.12`, which triggers `release.yml` to build
  both multi-arch images, push `0.0.12` + `latest` to Docker Hub and create the
  GitHub release. The tag push is the publish step and was only done on the
  operator's explicit instruction.

## Result

- Prep PR #65 squashed into `main` as **`7be8692`** (verified commit); CI for that
  SHA green.
- Annotated, GPG-signed tag object **`aef61e5`** -> commit `7be8692`, pushed
  (`git tag -v` good signature).
- `release.yml` run **46291087219** completed **success** in ~2h06m: audit gate
  -> both image jobs -> GitHub release, published `2026-11-29T19:48:32Z`
  (https://github.com/xy8000/bike_counter/releases/tag/v0.0.12, auto-generated
  changelog, no binary assets — same shape as v0.0.11).
- Docker Hub, both repos `amd64` + `arm64`:
  - `backend:0.0.12` = `backend:latest` = `sha256:0aacabca28d6d6572a847be5c00f8df58a6e4dc0c16a38c9fe6f0bd8208a6585`
  - `frontend:0.0.12` = `frontend:latest` = `sha256:3979bec20bfdc389d7a43bed5695ef6f70956f3620a92b404ff66481dd10a4bf`
  - image tags carry the cosign keyless signature from the workflow step
    ("Sign the images with cosign (keyless)" succeeded); the attestation itself
    was not re-verified here (`cosign` is not installed in this container).

## Definition of done

- [x] every `0.0.11` version string bumped to `0.0.12` (backend manifest + lock,
      frontend manifest + lock, compose image tags, README, OpenAPI example,
      workflow doc examples), no stale reference outside `plans/`
- [x] plan file added
- [x] local gates green (fmt, clippy, build, REST tests, audit, tsc, prettier,
      668 unit tests with coverage, actionlint)
- [x] prep merged into `main` through a pull request (#65 -> `7be8692`)
- [x] annotated `v0.0.12` tag pushed from the merged commit
- [x] `release.yml` published `xy8000/bike-counter-{backend,frontend}:0.0.12` +
      `:latest` and the GitHub release
