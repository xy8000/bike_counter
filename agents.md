# Agents

Conventions and required workflows for AI agents and contributors working in
this repository. **Read this file before making any change.**

## Workflow

1. **Write a plan first.** Before implementing anything, create or update a
   numbered plan document in [`plans/`](plans) — `plans/NN_<topic>_plan.md`,
   following the existing format. This is **mandatory**: every change gets a
   plan file, no exceptions.
2. **Implement** the change, keeping it scoped to the plan.
3. **Run the gates** before finishing (see below) — all must pass.
4. **Update the docs** the change touches ([`README.md`](README.md) and the
   plan file itself).
   Keep the plan file current as you go: tick every Definition-of-done /
   implementation checkbox (`- [ ]` → `- [x]`) the moment the item is done and
   keep its `Status:` line accurate — a finished plan must never carry unticked
   boxes or a stale status.
5. Do not risk wasting tokens for commands. Use tail / head when possible. The
   Make targets and [`scripts/`](scripts) are intentionally quiet: cargo runs
   with `--quiet`, and docker/npm build logs are redirected to a temp log that
   is only `tail`-ed on failure. When running a gate yourself, prefer `make
   check` / `make test-rest` over raw cargo, and pipe anything verbose through
   `tail -n 40` (or the script's own failure-only output) instead of dumping the
   full log.

### Plan-file format

Follow the layout of the existing numbered plans in [`plans/`](plans): a single
`# NN - <topic>` H1, immediately followed by a `Status:` line (e.g.
`Status: implemented`, `Status: in progress`, `Status: superseded`,
`Status: dropped`), then the plan body and a `## Definition of done` checklist.
Do not reference `ToDo.md` or `plans/README.md` (those files do not exist any
more).

## Logging

The backend logs through the [`tracing`](https://docs.rs/tracing) stack — **not**
`println!`/`eprintln!`. [`main.rs`](backend/src/main.rs) installs a
`tracing-subscriber` `fmt` subscriber with an RFC 3339 **UTC** timer and an
`EnvFilter` defaulting to `info` (override with `RUST_LOG`, e.g.
`RUST_LOG=debug`), so every log line carries a timestamp and a level.

- Use `tracing::info!` / `warn!` / `error!` / `debug!` for all backend logging
  (fully qualified is fine, no `use` needed) — never `println!`/`eprintln!`.
- `INFO` for lifecycle events, `WARN`/`ERROR` for problems, `DEBUG` for verbose
  diagnostics that must stay quiet by default.
- Do **not** add a second logging framework; `tracing` is the one logging stack.

## Required gates (run before finishing any change)

| Command | Purpose | Where CI enforces it |
|---|---|---|
| `make check` | `cargo fmt --check` + `cargo clippy --all-targets -- -D warnings` + frontend `prettier --check` + `cargo audit` (fails on any advisory; [`scripts/audit.sh`](scripts/audit.sh)) | split: fmt + clippy in [`ci.yml`](.github/workflows/ci.yml) (backend job), Prettier in `ci.yml` (frontend job), `cargo audit` in [`audit.yml`](.github/workflows/audit.yml) and as the release gate in [`release.yml`](.github/workflows/release.yml) |
| `make test` | Full test suite (Postgres repository tests spin up a Docker test container) | `ci.yml` backend job — `scripts/coverage.sh` runs the whole instrumented suite |
| `make test-rest` | REST endpoint tests only (in-memory mocks, no Docker required) | covered by the `ci.yml` backend job (a subset of the suite it runs) |
| `make coverage` | **Coverage gates — backend: fails when overall *production* line coverage is below `COVERAGE_THRESHOLD` (default 80%) or the core (`src/core/`) is below `CORE_COVERAGE_THRESHOLD` (default 95%); frontend: fails when whole-`src` Vitest line coverage drops below 80 % (see [`frontend/vitest.config.ts`](frontend/vitest.config.ts)); both mirrored by the mandated Codecov project status in [`codecov.yml`](codecov.yml)** | `ci.yml` backend + frontend jobs enforce the same thresholds |
| `make test-playwright` | **Frontend browser e2e — Playwright against the real Docker Compose stack seeded from a committed SQL fixture (all seven data sources; scheduled jobs disabled via config, no provider import — see [Frontend e2e](#frontend-e2e-playwright) below)** | [`e2e.yml`](.github/workflows/e2e.yml) — nightly on the default branch and on stack-touching PRs; **not a required check yet** |

### CI enforcement

| Trigger | Workflow | Gate |
|---|---|---|
| every push to `main`/`master`, every PR | [`ci.yml`](.github/workflows/ci.yml) | fmt, clippy, backend coverage (whole suite), Prettier, frontend unit coverage |
| dependency-affecting paths (`backend/Cargo.toml`, `backend/Cargo.lock`, `scripts/audit.sh`), push to `main`, **weekly schedule** | [`audit.yml`](.github/workflows/audit.yml) | `cargo audit` |
| stack-touching paths (`frontend/**`, `backend/**`, `docker-compose.yml`, `frontend/e2e/**`), **nightly on `main`** | [`e2e.yml`](.github/workflows/e2e.yml) | `make test-playwright` |
| `v*` tag push | [`release.yml`](.github/workflows/release.yml) | `cargo audit` as a hard `needs:` gate before images are built, pushed or signed |

Notes:

- `cargo audit` is path-scoped and weekly as well as PR-triggered on purpose:
  advisories appear against unchanged dependencies, so a commit-triggered run
  alone would miss them. The policy (hard fail on any advisory, no ignore list)
  lives only in [`scripts/audit.sh`](scripts/audit.sh).
- The Playwright job is intentionally **not** required for merge yet — it needs
  Docker Compose, Chromium and a cached basemap, and a slow flaky required check
  gets ignored. Make it required once it has been stable for a few weeks.
- CI is the backstop, not a substitute: run the gates locally before pushing.
  `make check` and `make test` are seconds-to-minutes locally and avoid a full CI
  round-trip for a formatting slip.


### Coverage

`make coverage` gates **both halves of the repo**:

- **Backend** — [`scripts/coverage.sh`](scripts/coverage.sh) runs the whole Rust
  test suite with LLVM instrumentation (`cargo-llvm-cov`) and **fails the build
  when overall production line coverage drops below `COVERAGE_THRESHOLD`
  (default 80%)** or when the **core** (`src/core/`, the domain + application
  layer) drops below `CORE_COVERAGE_THRESHOLD` (default 95%). Both thresholds
  are measured on **production code only**: lines inside `#[cfg(test)]` modules
  and standalone test files are excluded, so test scaffolding can never inflate
  the number. The composition root `backend/src/main.rs` is excluded as well —
  it is straight-line process wiring (dependency construction + `panic!` startup
  guards) that no unit test can execute; the same exclusion is applied by
  [`scripts/lcov-production-only.sh`](scripts/lcov-production-only.sh) and
  [`codecov.yml`](codecov.yml) so local, CI and Codecov agree. The core is pure
  hexagonal logic and is expected to be fully unit-tested in isolation with
  in-memory mocks, so its bar is higher than the adapters'.
- **Frontend** — it then runs `npm run test:unit:coverage` (Vitest + v8 over
  the whole `frontend/src`, React components included), which fails when the
  whole-`src` line coverage drops below the thresholds in
  [`frontend/vitest.config.ts`](frontend/vitest.config.ts) (lines/statements
  ≥ 80 %, functions ≥ 75 %, branches ≥ 70 %), mirroring the backend bar. The
  produced `frontend/coverage/lcov.info` feeds the Codecov `frontend` flag.

New code must keep coverage at or above the thresholds — prefer adding tests for
new behavior over lowering them.

Install the tooling once:

```bash
rustup component add llvm-tools-preview
cargo install cargo-llvm-cov
cargo install cargo-audit
```

Notes:

- The full coverage run needs Docker (Postgres test container), like `make test`.
- The standard cargo-llvm-cov report is at `target/coverage/html/index.html`
  (open it with `make coverage-open`); it includes test scaffolding, so its
  totals differ from the **production-only** gate numbers printed in the
  terminal. The lcov data is at `target/coverage/lcov.info`.
- For a one-off run use `COVERAGE_THRESHOLD=<percent>` and/or
  `CORE_COVERAGE_THRESHOLD=<percent> make coverage` — never commit a lowered
  threshold.

### Coverage reporting (Codecov)

Coverage is reported to [Codecov](https://codecov.io/gh/xy8000/bike_counter)
from the CI workflow ([`.github/workflows/ci.yml`](.github/workflows/ci.yml))
on every push / pull request and shown as the README badge:

- **backend** flag — the same `make coverage` run, uploaded as a
  **production-only** lcov (test scaffolding filtered by
  [`scripts/lcov-production-only.sh`](scripts/lcov-production-only.sh)), so the
  Codecov numbers match the gate thresholds above.
- **frontend** flag — the Vitest unit suite (jsdom + Testing Library) covers
  the **whole `frontend/src`**, React components included, and is gated at the
  same bar as the backend: [`frontend/vitest.config.ts`](frontend/vitest.config.ts)
  enforces ≥ 80 % lines/statements (plus 75 % functions / 70 % branches), so
  `npm run test:unit:coverage` fails below it. Run it standalone with
  `make test-unit` (no coverage) or together with the backend via
  `make coverage` / `make test-unit-coverage` (also produces
  `frontend/coverage/lcov.info`). Codecov **mandates** both flags: the per-flag
  project status in [`codecov.yml`](codecov.yml) enforces ≥ 80 % and can fail a
  pull request. The Playwright browser e2e suite is an additional layer and does
  not contribute to this unit coverage number.

### Frontend e2e (Playwright)

`make test-playwright` runs the browser e2e suite against the **real** Docker
Compose stack (nginx → backend BFF → Postgres) seeded from the committed
[`frontend/e2e/e2e-seed.sql`](frontend/e2e/e2e-seed.sql) fixture (schema + refinery
migration history + all seven data sources + every counting station/channel +
synthesized recent measurements + pre-finished jobs). The run is **fully
offline**: the scheduled background jobs are disabled via
`scheduled_jobs_enabled = false` in the temporary config the orchestrator writes
(so the backend can never start a data-import, asset-cleanup or tiles job), no
Protomaps/tile download is needed **provided** a pre-built `tiles/map.pmtiles`
already exists — the archive is **git-ignored**, so build it once with
`make tiles` (or reuse one from an existing checkout) before the first e2e run;
without it the frontend stays on "Downloading map…" and every map-dependent spec
fails. The backend healthcheck is overridden to `/health/live` so the boot wait
needs neither the PostgreSQL readiness probe nor the external providers
(readiness itself is provider-free; provider reachability is informational on
`/health/providers`). The specs live in
[`frontend/e2e/`](frontend/e2e) with the config in
[`frontend/playwright.config.ts`](frontend/playwright.config.ts); the
[`scripts/e2e-playwright.sh`](scripts/e2e-playwright.sh) orchestrator boots the
stack via the [`frontend/e2e/docker-compose.e2e.yml`](frontend/e2e/docker-compose.e2e.yml) override (seed
mount + healthcheck), waits for readiness and the seeded stations per city, runs
`npx playwright test`, then tears everything down (a pre-existing `config.toml`
is backed up and restored).

- **Run**: `make test-playwright` (needs Docker; first run also installs the
  Chromium browser via `npx playwright install chromium`, or run
  `make playwright-install` once). **Note**: the run is isolated from your
  development data — it uses dedicated
  `postgres_data_e2e`/`garage_meta_e2e`/`garage_data_e2e` volumes (see
  [`frontend/e2e/docker-compose.e2e.yml`](frontend/e2e/docker-compose.e2e.yml)) that are
  dropped and re-seeded from the fixture on every run, so the dev
  `postgres_data`/`garage_meta`/`garage_data` volumes are never cleared. The
  override also renames every container (`*_e2e`) and publishes the stack on
  **18080** (backend) / **18081** (frontend), so the suite can run next to a
  development stack that already owns 8080/8081.
- **Fresh volume**: on a brand-new e2e volume Postgres runs
  `docker-entrypoint-initdb.d` on a temporary server and then restarts it, so the
  backend's first connection can be dropped. Startup tolerates this through the
  bounded initial-connection retry in
  [`pool.rs`](backend/src/adapter/driven/postgres/pool.rs:41) (30 attempts x 1 s);
  do not remove it without keeping the e2e stack bootable from an empty volume.
- **Regenerate the fixture**: [`scripts/dump-e2e-fixture.sh`](scripts/dump-e2e-fixture.sh)
  re-creates [`frontend/e2e/e2e-seed.sql`](frontend/e2e/e2e-seed.sql) from a running stack
  (e.g. after a schema change).
- **Requirements**: Docker Compose v2, Node.js/npm with the frontend deps
  installed (`npm ci` in [`frontend/`](frontend)).
- **Update**: add/change specs in [`frontend/e2e/`](frontend/e2e) and re-run
  `make test-playwright`. The map markers expose the station name via
  `alt`/`title` for locators.
- **Target**: point Playwright at another stack with `FRONTEND_URL` (default
  `http://localhost:18081`) and `APP_URL` (default `http://localhost:18080`).

## Definition of done

- [ ] Plan file in [`plans/`](plans) updated
- [ ] `make check` green
- [ ] `make test` and/or `make test-rest` green
- [ ] `make coverage` green (coverage at/above the threshold)
- [ ] `make test-playwright` green when the change touches the frontend UI
- [ ] `README.md` and plan docs updated as needed
