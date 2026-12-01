# 180 - Dependency refresh: Rust, npm, GitHub Actions and container bases

Status: implemented

## Context

Operator request: bring every dependency up to its latest version for frontend
and backend, determine the latest versions independently, and check the pinned
versions. No behaviour change is intended — the existing gates decide what stays.

## What was outdated (checked, not guessed)

- **Rust** — `cargo update` moved **134** packages. Fourteen **direct**
  requirements were behind the resolved versions and were raised so the manifest
  matches the lock (arrow/parquet 60.0 → 60.2, tokio 1.53 → 1.54, toml 1.1 → 1.2,
  tower-http 0.6.8 → **0.7.1**, zip 9.1 → 9.9, plus bytes, flate2, openssl, sha2,
  tracing, tracing-subscriber, ureq, uuid).
- **npm** — 18 packages were out of date; all now sit on their latest release,
  including two majors: `@testing-library/jest-dom` 7 → 8 and `jsdom` 30 → 31.
- **GitHub Actions** — all 15 actions are pinned by commit SHA and every one was
  behind its latest release (e.g. `actions/cache` v4-era → v6.1.0,
  `actions/checkout` → v7.0.1, `docker/build-push-action` → v7.4.0,
  `taiki-e/install-action` → v2.90.11).
- **Container bases** — pinned by digest with no tag recorded (backend `rust`,
  `alpine`; frontend `node`, `nginx`), so the digest could not be mapped back to a
  version; `dxflrs/garage` was at **v2.4.1** while **v2.6.0** is current.
- **Node** — `.nvmrc` said 24; **26.13.1** is the current LTS.

## Decisions

1. **Rust majors within 0.x are treated as breaking and verified by building.**
   `tower-http` 0.6 → 0.7 compiles unchanged (`cargo build --all-targets`, clippy
   `-D warnings`), so it is taken. `testcontainers` stays at **0.27.3**: the
   latest `testcontainers-modules` (0.15.0) pins `testcontainers ^0.27`, so 0.28
   would force the modules crate backwards — the combination in the manifest is
   the newest consistent one. The existing comment in `Cargo.toml` now says why
   it is deliberately held.
2. **npm majors are verified by the suite, not assumed safe.** `tsc --noEmit`
   and all 668 unit tests pass with jest-dom 8 and jsdom 31; coverage is
   unchanged (96.57 % lines).
3. **Actions get a version comment** next to the new SHA (`# v7.0.1`). They were
   previously bare SHAs, which made "is this current?" a GitHub lookup per line;
   the comment keeps the pin auditable without a network round-trip.
4. **Container bases now carry their tag** (`rust:1-alpine@sha256:…`,
   `node:26-alpine@sha256:…`, `alpine:3.24@…`, `nginx:1.31-alpine@…`). The digest
   still makes the build reproducible, and the tag makes the intended stream
   visible; the digests are the current ones for those tags.
5. **`.nvmrc` 24 → 26** to match the current LTS (and the local runtime the tests
   already ran on).
6. **`postgres:18-alpine` is left alone**: it is a floating tag that already
   tracks the newest 18.x, and a major bump is a database migration decision, not
   a dependency refresh.
7. **SonarCloud `docker:S8431` on those four `FROM …:tag@sha256:…` lines is
   knowingly not addressed** (recorded in plan 191): the tag keeps the base
   stream readable and the digest keeps the build reproducible, which is exactly
   what this refresh asked for, so neither half is dropped.

## Verification

- `cargo build --all-targets`, `cargo fmt --check`, `cargo clippy --all-targets -D warnings`: clean
- `cargo test … adapter::driving::rest::tests`: **158 passed**
- `./scripts/audit.sh`: `audit: OK`, 0 vulnerabilities (3 informational warnings, all unmaintained/yanked crates without a fixed upgrade)
- `npx tsc -p tsconfig.json --noEmit`: clean
- `npm run test:unit:coverage`: **668 tests**, 96.57 % lines / 96.01 % statements / 89.87 % branches
- `npm audit`: **0 vulnerabilities**
- `prettier --check`: clean · `actionlint`: clean on all four workflows

Not verifiable in this container (no Docker daemon): the rebuilt backend/frontend
images (`rust:1-alpine`, `node:26-alpine`, `nginx:1.31-alpine`), the garage
**v2.6.0** boot and the full Playwright e2e run. `e2e.yml` runs on this PR
because it touches `frontend/` and `docker-compose.yml`, so the container and
garage bumps get their first real exercise there.

## Definition of done

- [x] Rust dependencies at latest consistent versions, manifest and lock in sync
- [x] npm dependencies at latest, incl. the jest-dom/jsdom majors
- [x] Every pinned GitHub Action updated to its latest release SHA with a version comment
- [x] Container bases pinned to current tag digests, garage bumped to v2.6.0, `.nvmrc` on Node 26
- [x] Local gates green (build, clippy, fmt, REST tests, audit, tsc, 668 unit tests, coverage, prettier, actionlint)
- [ ] Full CI green (SonarCloud + coverage + Playwright) — this PR

## Out of scope

- Postgres major upgrades
- Dependabot/Renovate automation
