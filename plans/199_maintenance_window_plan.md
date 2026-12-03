# 199 — Maintenance window: a progress-aware page instead of a white error

Status: merged as `556dc74` (#102)

## Problem

Migrations run inside `create_pool_with` (`adapter/driven/postgres/pool.rs`), **before**
the HTTP server binds. While a migration runs, nothing listens on the backend port, so the
SPA loads, fires its first requests into a closed socket, and shows the generic error state.
For a one-minute migration that is ugly; for the `measurements.id` rewrite (13 GB, minutes to
tens of minutes) it is a broken product.

The operator asked for: the backend log shows the migration steps; the frontend still starts and
shows a maintenance page naming the step that is running and when that step was last validated
("updated 4 s ago").

## Shape

The server must be reachable **while** migrations run, and every data route must refuse to
serve half-migrated data. So readiness becomes an explicit, observable state instead of a fact
implied by "the process is listening".

```
main()
  ├─ create pool WITHOUT migrations          (pool.rs gains `create_pool_only`)
  ├─ start HTTP listener  ────────────────────────────────┐  (always up)
  ├─ spawn migration task                                 │
  │    ├─ step: "V33 …"  → status Running                 │
  │    ├─ heartbeat every 2 s: `SELECT 1` on a side conn  │  → lastValidatedAt
  │    └─ all steps done → status Idle                    │
  └─ build services, publish them into AppState           │
```

### Readiness gate (driving adapter)

A middleware in front of the router:

- `GET /api/v1/maintenance` and `GET /health` → always answered.
- everything else while the window is active → **503**, `Retry-After: 5`, body
  `{"maintenance": true, "retryAfterSeconds": 5}`.
- once idle → the request continues to the real handler.

The handler layer never observes a half-built `AppState`, because services are only published
after the last step. Until then the gate short-circuits every data route.

### Domain

`core/domain/maintenance/` — a `MaintenanceWindow` aggregate:

| Concept | Rule |
| --- | --- |
| `MaintenanceStep` | `name`, `status` (Pending / Running / Done / Failed), `started_at`, `finished_at`, `last_validated_at` |
| `MaintenanceWindow` | ordered steps, `current()`, `is_active()`, `mark_running(name, now)`, `mark_done(name, now)`, `validate(now)` |
| invariants | at most one step Running; a step cannot go Done before Running; `validate` only moves `last_validated_at` forward; transitions are total functions returning `Result` |

Pure, no I/O, fully unit-tested. The steps are derived from the pending migrations the runner
reports, plus a synthetic `connect` step.

### Ports and adapters

- `MaintenanceStatusPort` (read side, used by the HTTP adapter): `fn current(&self) -> MaintenanceView`.
- The writer is the migration runner itself; it holds the same `Arc<MaintenanceState>` — an
  in-process adapter, because a maintenance window is by definition single-process. No DB table,
  no shared volume: if the process is gone, the window is over or the container is down, and
  then there is nothing to show anyway.
- Heartbeat: a 2 s ticker runs `SELECT 1` on its own connection and calls `validate(now)` — that
  is what "last validated" means, an actual round trip, not a timestamp we set optimistically.

### API contract

`GET /api/v1/maintenance` → `200`

```json
{
  "active": true,
  "startedAt": "2026-12-03T09:12:04.011Z",
  "serverTime": "2026-12-03T09:14:31.226Z",
  "steps": [
    { "name": "V33__measurements_id_bigint", "status": "running",
      "startedAt": "2026-12-03T09:12:05.400Z", "finishedAt": null,
      "lastValidatedAt": "2026-12-03T09:14:30.998Z" },
    { "name": "V34__measurements_id_swap", "status": "pending", "startedAt": null,
      "finishedAt": null, "lastValidatedAt": null }
  ]
}
```

When idle: `{"active": false, "serverTime": "…"}`. `serverTime` lets the client compute age
without trusting its own clock, and the client renders `updated Xs ago` from
`serverTime - lastValidatedAt` while ticking locally between polls.

### Frontend

- New route `/maintenance` (`features/maintenance/MaintenancePage.tsx`), reachable directly and
  entered automatically.
- A shared request wrapper notes a 503 with `maintenance: true` **or** a network error on the
  first payload fetch, stashes the intended URL in session storage and navigates to
  `/maintenance`.
- The page polls `/api/v1/maintenance` every 3 s, renders the step list (done / running /
  pending, with the running one highlighted), the running step's `updated X s ago` (ticking each
  second locally), and a "back to the app" action that re-navigates to the stashed URL once
  `active` is false.
- Design: same shell as the rest of the app, no fake spinner-only screen; a short line explains
  *why* ("The database is being upgraded — this is expected and takes a few minutes").

### Tests

- Domain: state-machine unit tests (ordering, one-running, validate monotonic, done-before-run
  rejected, failed step blocks).
- HTTP: the gate returns 503 + `Retry-After` on a data route and 200 on `/api/v1/maintenance`
  while active; both pass through when idle.
- Vitest: page renders steps, highlights the running one, shows the age, flips to the return
  action when `active` turns false, handles a stale/failed poll without losing the page.
- Playwright: intercept `/api/v1/**`, answer 503 + a maintenance payload, assert the page appears
  and the age updates across two polls, then answer `active: false` and assert the app returns to
  the requested route.

## Out of scope

- Partitioning and retention (own feature, see 200).
- A progress *percentage*: the steps are the unit of truth. Postgres cannot report row-level
  progress for `ALTER TABLE … ADD COLUMN … IDENTITY` in a way that survives a restart, and a
  percentage that jumps or lies is worse than an honest step list.

## Logging

Each transition is one structured line: `maintenance step started name=… pending=…`,
`maintenance step done name=… took=…s`, `maintenance heartbeat ok age=…ms`. Startup keeps
logging *which* migrations ran, unchanged.

## Implementation notes and decisions (not covered by the design above)

- **Advisory lock.** Refinery 0.10 applies each migration in its own transaction but does
  not take an advisory lock of its own. The migration run therefore takes
  `pg_advisory_lock` on its dedicated connection for the whole step list (key
  `bike_ctr`), releases it explicitly and relies on session close as the backstop. The
  lock is acquired before the applied-migration query, so two instances cannot apply
  migrations concurrently. `runner.run_iter` applies exactly one migration per `next()`;
  the runner announces the next step *before* pulling it, which is what makes the
  "running" step truthful.
- **The window closes immediately before the router is published, not after the last
  step.** A fully `done` step list is not enough: the services and the real router are
  built in the gap after the last migration. `MaintenanceWindow::finish` therefore runs
  first and `BootstrapGate::publish` second. The gate already suspends every data route
  while no router is published, so the construction gap stays closed, and a failed
  `finish` can never leave a published router behind an active window (which would answer
  503 on every data route until the process restarts).
- **Failure behaviour.** A failed migration records the step as `failed` and keeps the
  window active. The process never publishes the services, waits
  `MIGRATION_FAILURE_GRACE` (30 s) so an open maintenance page can show the failed step,
  and then exits non-zero. Compose (`restart: unless-stopped`) restarts the container and
  the migration is retried; data routes are never served on a partial schema.
- **Compose depends_on.** The frontend now depends on the backend with
  `condition: service_started` instead of `service_healthy`. With `service_healthy` nginx
  would not start until the migration had finished, so there would be no page to show.
- **Health during the window.** The bootstrap gate answers `/health/live` with `200`,
  `/health/ready` with `503` (not ready) and `/api/v1/maintenance` with the step list
  itself; the real health handlers only exist after the services are built.
- **Heartbeat logging** is `debug!` (every 2 s would flood the default `info` log); step
  transitions stay `info!`/`error!`.
- **Frontend auto-return.** The page shows the "Back to the app" action and, when it was
  entered from a stashed URL, navigates back by itself after 1.5 s. A direct visit to
  `/maintenance` keeps the button and falls back to `/`.
- **Test seam.** jsdom's `location.assign` is unforgeable, so the redirect goes through a
  module-level `maintenanceNavigation` seam that the unit suite replaces with a no-op
  (the lib tests spy on it); production never replaces it.

## Definition of done

- [x] `MaintenanceWindow` aggregate with a pure state machine and invariant tests
- [x] `create_pool_only` + dedicated migration connection under an advisory lock;
      `create_pool_with` removed (no second migration path)
- [x] listener binds before migrations; `BootstrapGate` answers `/api/v1/maintenance`
      and health while active and publishes the real router after the services
- [x] gate middleware: 503 + `Retry-After: 5` + maintenance body on data routes
- [x] `GET /api/v1/maintenance` contract, OpenAPI entry and README documentation
- [x] HTTP tests for the gate, the bootstrap gap and a failing migration
- [x] 2 s `SELECT 1` heartbeat with `lastValidatedAt` monotonicity
- [x] frontend `/maintenance` page, shared fetch wrapper redirect and Vitest tests
- [x] Playwright spec with an intercepted window; verified it fails on the pre-change build
- [x] `cargo fmt --check`, `clippy -D warnings`, non-DB backend tests, Prettier, `tsc`,
      per-file e2e `tsc`, `npm run test:unit`

## Deferred to CI

- `make test` / backend coverage and `make test-playwright` need a Docker daemon / the
  Compose stack, which this environment does not provide. CI (`ci.yml`, `e2e.yml`) covers
  both; the new Playwright spec was exercised locally against a built `dist/` with
  intercepted API routes and was verified to fail on the pre-change build.
