# 178 - Enforce the documented gates in CI (`cargo audit`, Playwright e2e, release gate)

Status: implemented

## Context

Issue [#60](https://github.com/xy8000/bike_counter/issues/60): `agents.md` declares
five required gates, but two of them are wired into no workflow — `cargo audit`
(the third half of `make check`) and `make test-playwright`. CI can therefore be
green while a change fails a gate the repo calls mandatory, and `release.yml`
publishes and cosign-signs images on a tag push with no audit and no dependency
on `ci.yml`.

## Decisions

1. **Two new workflows instead of more jobs in `ci.yml`.**
   The issue proposes new jobs inside `ci.yml`, but the path scoping it also asks
   for (`pull_request.paths`) exists only at workflow level — putting `paths:` on
   `ci.yml` would skip the coverage gates for unrelated PRs, which is worse.
   Job-level `if:` filtering would need an extra third-party paths-filter action.
   Separate workflows keep `ci.yml` a required-check surface that still runs on
   every PR, and give each new gate exactly the triggers it needs.
2. **`audit.yml` runs on dependency-affecting changes, `main`, and weekly.**
   Advisory feeds change without commits, so a PR-only gate is not enough; the
   weekly `schedule` is what catches a new RustSec advisory against an unchanged
   transitive crate. `scripts/audit.sh` stays the single implementation (no
   duplicated policy), and its default hard-fail-on-any-advisory policy is kept.
3. **`e2e.yml` runs nightly on the default branch and on frontend/stack-touching
   PRs, and is deliberately not a required check yet.** Rebuilding the Compose
   stack plus a Chromium download on every PR would produce a slow, flaky check
   people learn to ignore; it becomes required once it has been stable for a
   while.
4. **The basemap archive is cached, not committed.** `tiles/*.pmtiles` is
   git-ignored and the backend only becomes healthy after the tiles build, so an
   uncached CI run would rebuild Protomaps every time and risk the script's
   5-minute readiness wait. `actions/cache` on `tiles/map.pmtiles` builds it once
   and restores it afterwards.
5. **`release.yml` gates publishing on the audit.** A cross-workflow `needs` does
   not exist, so the audit runs as its first job and `build-and-push` depends on
   it; a tagged release can no longer ship an image while a known advisory is
   open.
6. **All new actions are pinned by commit SHA**, matching the existing workflows.

## Implementation

- `.github/workflows/audit.yml` — `cargo-audit` job: `pull_request` + `push` on
  `backend/Cargo.toml`, `backend/Cargo.lock`, `scripts/audit.sh`, the workflow
  itself; weekly `schedule`; `workflow_dispatch`.
- `.github/workflows/e2e.yml` — Playwright job: `pull_request` on
  `frontend/**`, `backend/**`, `docker-compose.yml`, `frontend/e2e/**`,
  `scripts/e2e-playwright.sh`, the workflow itself; nightly `schedule`;
  `workflow_dispatch`. Caches `tiles/map.pmtiles` and `~/.cache/ms-playwright`,
  builds the archive only on a cache miss, then runs `make test-playwright`.
- `.github/workflows/release.yml` — new `audit` job; `build-and-push` gets
  `needs: audit`.
- `.github/workflows/ci.yml` — header comment corrected: the e2e suite now runs
  in `e2e.yml`, the coverage jobs here stay as they are.
- `agents.md` — "Required gates" table gains a CI column and a short
  "CI enforcement" section: which gate runs where, which triggers, and the one
  gate that is still local-only (none after this change; e2e is nightly + PR but
  not required).
- `scripts/e2e-playwright.sh` — comment corrected: the archive is prebuilt and
  CI-cached, not committed.

## The gate found a real advisory on the way in

`scripts/audit.sh` failed on the branch tip before this PR existed: **`url 2.5.8`
carries [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592)**
(stack overflow in `Url::origin()` on nested `blob:` URLs), patched in 2.5.9.
Shipping the gate while it is red would turn every following PR and every tag
push red, so the lockfile is fixed in the same change:

- `cargo update -p url --precise 2.5.9` — `url` is transitive (`attohttpc` /
  `aws-creds` / `rust-s3`, `bollard`, …), no `Cargo.toml` edit
- `form_urlencoded` 1.2.2 → 1.2.3 comes with it
- `scripts/audit.sh` afterwards: **`audit: OK`**, 0 vulnerabilities, 7 allowed
  warnings (unmaintained/yanked crates with no fixed upgrade available)

This is the gate doing its job, not a workaround: the fix is a patch-level
lockfile bump, and the alternative — an ignore list — is precisely what
`scripts/audit.sh` documents that it refuses to have.

## First CI run of `e2e.yml` failed — and why

The first run of the new workflow on this PR failed in 18 s at
*Build the basemap archive (cache miss)*:

```
ERROR: config.toml not found. Mount one into /app, e.g.
  -v ./config.toml:/app/config.toml:ro
make: *** [Makefile:31: tiles] Error 1
```

`make tiles` runs `bike_counter tiles` through the backend image, and
`backend/docker/entrypoint.sh` refuses to start without `/app/config.toml`. Only
`config.toml.example` is committed (`config.toml` is git-ignored), so the job has
to provide one. The `tiles` subcommand needs no database, only `[maps]`, so the
example config is sufficient.

Two fixes, both verified by re-running the workflow on the same PR:

- a step that copies `config.toml.example` to `config.toml` before the basemap
  build (the e2e script backs it up and restores it while it runs with its own
  temporary config);
- `playwright install --with-deps chromium` in the workflow instead of leaving
  the browser install to the script, so the shared libraries Chromium needs are
  present on a bare runner (`--with-deps` needs sudo, which the hosted runners
  have).

The second run got past the config and failed inside the tiles build:
`failed to create /data/.pmtiles-bin: Permission denied`. The backend image runs
as **uid 1000** (`backend/Dockerfile`), the hosted runner as uid 1001, so the
bind-mounted `tiles/` is not writable by the container.

The first attempt at that (`chmod a+rwX tiles`) made the workflow green but the
SonarCloud quality gate on the PR went red: `githubactions:S2612` (granting write
access to others) and `githubactions:S6505` (`npm exec` may install packages on
demand) are both new security findings, and the gate fails on any new security
rating above 1. The workflow therefore does neither:

- the Makefile gained `TILES_RUN_USER` and the job builds with
  `make tiles TILES_RUN_USER="$(id -u):$(id -g)"`, so the container writes as the
  runner's own uid and no permission bit has to be loosened;
- Chromium is installed through `frontend/node_modules/.bin/playwright` directly
  instead of `npm exec`.

## Definition of done

- [x] `cargo audit` runs on dependency-affecting PRs, on `main`, and weekly; a failing advisory fails the job
- [x] The scheduled run catches an advisory against an unchanged dependency (no commit needed for the trigger)
- [x] Playwright e2e runs nightly on the default branch and on stack-touching PRs
- [x] `agents.md` "Required gates" table states which gates CI enforces and which remain local-only
- [x] `release.yml` cannot publish an image while the audit gate is red

## Out of scope

- Dependabot / Renovate configuration (the issue mentions it as context, not as a
  requirement): separate change, needs an owner decision on cadence and grouping.
- Making the e2e job a required check: only after it has been stable.
