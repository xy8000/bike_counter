# Bike-Counter

[![GitHub Release](https://img.shields.io/github/v/release/xy8000/bike_counter?sort=semver)](https://github.com/xy8000/bike_counter/releases)
[![Backend pulls](https://img.shields.io/docker/pulls/xy8000/bike-counter-backend?label=backend%20pulls)](https://hub.docker.com/r/xy8000/bike-counter-backend)
[![Frontend pulls](https://img.shields.io/docker/pulls/xy8000/bike-counter-frontend?label=frontend%20pulls)](https://hub.docker.com/r/xy8000/bike-counter-frontend)
[![codecov](https://codecov.io/gh/xy8000/bike_counter/graph/badge.svg?token=SVV43HD622)](https://codecov.io/gh/xy8000/bike_counter)
[![Quality gate status](https://sonarcloud.io/api/project_badges/measure?project=xy8000_bike_counter&metric=alert_status)](https://sonarcloud.io/summary/new_code?id=xy8000_bike_counter)

**Bike-Counter** lets you explore and analyse the public bicycle-counting
stations of **Münster, Bonn, Hamburg, Leipzig** and selected **Eco-Counter**
stations. The measurement data is imported automatically from the cities'
official Open Data / public sources — most cities need no API keys.

The project ships as a self-hosted web application plus an HTTP API:

- a **React frontend** with an interactive map, station statistics and charts;
- a **Rust backend** (Axum) backed by **PostgreSQL** that imports, stores and
  aggregates the data;
- a **Docker Compose** stack that runs the whole system with one command.

## Features

- **Interactive map** — one marker per counting station that has GPS
  coordinates, on a self-hosted basemap (no third-party tile servers). Stations
  that sit close together are grouped into clusters that zoom in when clicked.
- **Search** — find a station by name and jump straight to it on the map.
- **Sidebar** — lists the stations currently visible on the map, each with its
  name, description, channel count and the bikes counted in the latest full
  local day.
- **Live summary** — the header shows how many stations and channels are
  tracked and how many bikes were counted across all of them, together with the
  last successful data update.
- **Station detail page** (`/stations/:id`) — per station: overview statistics
  (bikes in the last day / week / month / year and the all-time total), its
  image, and a shared timeframe selector (last 24 hours, current + previous
  week, last 30 days, the current year, or an individual date range). The
  selector drives bar charts that compare the selected period with the previous
  one, weekday and hour-of-day radars, the share per channel, detailed
  per-channel statistics and a "bikes per month" chart.
- **Station summary page** (`/summary`) — aggregate the stations currently
  visible on the map into one comparison view (charts + per-station
  statistics). The view is encoded in the URL, so it can be shared and
  restored.
- **Trend settings** — an "exclude new stations from trends" option keeps
  stations that only started counting recently from skewing comparisons.
- **Dark mode & responsive layout** — the UI follows the operating system's
  colour scheme and adapts from phones (full-screen drawer) to tablets and
  desktops.
- **Machine access** — a public REST API and an OpenData bulk export for
  automated consumers (see [Open data & API](#open-data--api)).

## Quick start

Run the whole stack (PostgreSQL + backend + frontend) with Docker and the
Compose v2 plugin:

```bash
# 1. Create your configuration from the tracked template
cp config.toml.example config.toml

# 2. Start the stack (via the Makefile, or directly: docker compose up --build)
make run

# 3. Open the web app
open http://localhost:8081
```

The first start builds the Docker images. The backend comes up immediately and
generates the self-hosted map basemap in the background (this downloads the
pinned map extract, so it needs internet access and can take a while); the map
shows a "Downloading map…" loading state until the basemap is ready. `make down`
stops the stack and keeps the database; `make logs` follows the logs of all
services.

> The template enables every supported city. If you only want a subset — or no
> automatic imports at all — edit the `[[data_sources]]` entries in
> [`config.toml`](config.toml); see [Configuration](#configuration).

### Running the released images

Instead of building from source, the released images on Docker Hub can be
pulled directly — the `backend` and `frontend` services in
[`docker-compose.yml`](docker-compose.yml) pin the published image names
(`xy8000/bike-counter-backend:0.0.14`, `xy8000/bike-counter-frontend:0.0.14`)
alongside their `build:` blocks, so `docker compose pull` fetches the release
and `docker compose up` (without `--build`) runs it:

```bash
# 1. Create your configuration from the tracked template
cp config.toml.example config.toml

# 2. Pull the released images
docker compose pull

# 3. Start the stack
docker compose up -d
```

The first start downloads and builds the self-hosted map basemap in the
background (it needs internet access and can take a while); the backend reports
healthy immediately and the map shows a "Downloading map…" loading state until
the basemap is ready. `make down` stops the stack and keeps the database. New
releases ship as GitHub releases with matching Docker Hub tags (`0.0.14`,
`latest`).

## Services

Once running, the stack exposes:

| What | URL |
| --- | --- |
| Web application | <http://localhost:8081> |
| Swagger-UI (API documentation) | <http://localhost:8080/swagger-ui/> |
| OpenAPI JSON document | <http://localhost:8080/api-docs/openapi.json> |
| Public REST API | <http://localhost:8080/api/v1> |
| BFF API (used by the web app only) | <http://localhost:8080/api/bff> |

Operational health endpoints:

- `GET /health/live` — liveness: `200` while the backend process is running.
- `GET /health/ready` — readiness: `200` when the **internal** dependencies
  (PostgreSQL) are up, `503` otherwise. It performs **no external network I/O**,
  so an unreachable open-data provider never marks the stack unhealthy. This is
  also the Docker healthcheck target.
- `GET /health/providers` — informational reachability of every configured
  external data source. It **always** returns `200` with one component per
  provider (`status` `up`/`down` plus the `error` when down) and an overall
  `status` of `up` or `degraded`; the result never gates readiness. The probe
  opens a TCP connection per provider, so the call can take as long as the OS
  connect timeout when a host is unreachable.

### Startup maintenance window

The HTTP listener binds **before** the database migrations run, so the web app
stays reachable while a long migration (e.g. a 13 GB table rewrite) is in
progress:

- `GET /api/v1/maintenance` — always answered. While the window is active it
  lists the ordered migration steps, the one running and when it was last
  validated by a real `SELECT 1` round trip (`lastValidatedAt` plus the server
  clock in `serverTime`). When idle it answers `{"active": false, "serverTime":
  "…"}`.
- Every other `/api/v1` and `/api/bff` route answers `503` with
  `Retry-After: 5` and `{"maintenance": true, "retryAfterSeconds": 5}` until the
  migrations finished and the services are published.
- `/health` and `/health/live` stay `200`; `/health/ready` answers `503` while
  the window is active (the data routes are not usable yet).
- The SPA stores the URL the user asked for, renders `/maintenance` with the step
  list and the running step's `updated X s ago` (or `waiting for the first check`
  until the heartbeat has actually validated it), and returns to the stored route
  automatically once the window ends.

The Compose frontend therefore starts as soon as the backend container is
started (not only when it is healthy), which is what lets nginx serve the
maintenance page during the migration.

## Configuration

All configuration lives in a single [`config.toml`](config.toml) file
(gitignored), and every option is documented line by line in the tracked
template [`config.toml.example`](config.toml.example). The database schema is
created and migrated automatically on startup; scheduled background jobs keep
the imported data up to date.

- **Database** — `database_url`, `database_user`, `database_password`,
  `database_name`. Under Docker Compose point them at the `db` service
  (`postgres://db:5432`, as in the template).
- **Data sources** — one `[[data_sources]]` entry per source, with a display
  `name`, a provider `type` and provider-specific `vars`. Currently supported:

  | Source | Provider type |
  | --- | --- |
  | Münster (public Open Data archive) | `münster_opendata_github_provider` |
  | Bonn (official GeoJSON + CSV) | `bonn_opendata_http_provider` |
  | Hamburg (official SensorThings API) | `hamburg_sta_http_provider` |
  | Leipzig (official WFS layers) | `leipzig_wfs_http_provider` |
  | Eco-Counter (public Eco-Visio API) | `eco_counter_v1_http_provider` |
  | Eco-Counter (official API, access token) | `eco_counter_v2_http_provider` |
  | Eco-Counter (public dashboard scrape) | `eco_counter_web_http_provider` |

  The exact `vars` for every provider are documented in the template and in the
  adapter READMEs under
  [`backend/src/adapter/driven/`](backend/src/adapter/driven).
- **Optional services** — `[asset_storage]` (S3/Garage bucket holding the
  counting-station images), `[opendata]`/`[opendata_storage]` (bulk-export
  schedule and bucket) and `[maps]` (self-hosted basemap settings).
- **Scheduled jobs** — the top-level cron/heartbeat keys control the background
  jobs (`data_source_update_cron`, `asset_cleanup_cron`, `measurement_rollup_cron`,
  …). `measurement_rollup_cron` maintains the hourly/daily measurement rollups
  that back the web app's charts and overviews.

## Open data & API

Machine consumers get two HTTP surfaces plus a bulk export:

- **Public REST API** (`/api/v1`) — read-only resources for counting stations,
  channels, measurements, data sources and background jobs, with HATEOAS links.
- **OpenData bulk export** (`/api/v1/opendata`) — the processed, immutable
  measurement data as per-station and global **daily** and **monthly** files in
  `parquet`, `csv.gz` and `json`. Files are published once per period and never
  rewritten.
- **BFF API** (`/api/bff`) — the aggregation API used by the web frontend. Its
  coarse aggregates (overview metrics, monthly totals, the 30-day/year graphs
  and the hour-of-day radars) are served from pre-aggregated **hourly/daily
  rollup tables** maintained by the `measurement_rollup` job and refreshed right
  after each import, instead of scanning the raw measurement history; only the
  5-minute day graph and sub-hourly custom ranges read the raw measurements.
  The per-data-source **import-run history**
  (`/api/bff/data-sources/{id}/imports`) is paginated with `offset`/`limit`
  (newest 50 runs by default) and returns the `total` count plus HATEOAS
  `next`/`prev` links, so the **Import jobs** table never loads an unbounded
  list. Each row carries the canonical `RUNNING` / `FINISHED` / `FAILED` status,
  and a running import's warnings, errors, new measurements and new stations
  are updated live while the job runs; the page polls every 5 seconds until the
  run finishes. The header info dialog additionally reports the **database
  storage footprint** (`/api/bff/storage`): the database total plus the biggest
  tables with their heap/index split, row estimate, dead tuples and last
  autovacuum, all as raw bytes (the frontend formats them) and read from the
  Postgres catalogs, so a total can be cross-checked against
  `pg_database_size(...)` / `pg_total_relation_size(...)` in `psql` (the pretty
  `\l+` / `\dt+` columns use `pg_size_pretty`, whose unit promotion differs).
  The **per-data-source aggregates** behind the detail page are a stored read
  model: the data-source job computes them once when a run finishes
  (`data_source_analytics`, written after the run is finalized), so
  `/api/bff/data-sources/{id}` is a primary-key read and the numbers carry the
  `aggregates_computed_at` instant they describe. The page's three sections are
  separate requests — the detail aggregates, the map stations
  (`/api/bff/data-sources/{id}/stations`) and the import history — so the map and
  the table render without waiting for the aggregate payload, and the live run
  status is polled on its own cheap endpoint (`/status`).

The complete endpoint reference (parameters, schemas, examples) is served by
Swagger-UI at <http://localhost:8080/swagger-ui/>. The backend port is published
on loopback only (`127.0.0.1:8080`) because the browser reaches the API through
nginx; use an SSH tunnel or a compose override to open Swagger-UI from another
machine.

### Authentication model

Everything readable is anonymous: the whole BFF (`/api/bff`), the read-only
`/api/v1` endpoints and the OpenData tree need no credentials. The six
data-mutating routes — `PATCH /api/v1/counting-stations/{id}`, the
`persistent_state` `PUT`/`DELETE` routes, `DELETE
/api/v1/data-sources/{id}/imported_until` and `POST /api/v1/jobs/{id}/cancel` —
are only **registered when `admin_token` is configured**, and then require
`Authorization: Bearer <admin_token>` (constant-time comparison; `401` with
`WWW-Authenticate: Bearer` on failure). Without a token those routes answer
`404`: the write surface fails closed instead of being open. They are grouped
under the **Admin API** tag in Swagger-UI, which offers an authorize button.

### Health endpoints

| Endpoint | Meaning |
| --- | --- |
| `/health/live` | the process is running |
| `/health/ready` | **Postgres reachable** — the only readiness signal (Docker healthcheck) |
| `/health/providers` | informational third-party and object-storage reachability, cached for 30 s, always `200` |

Provider reachability never gates readiness: a slow or unreachable city website
cannot make the service unready or block the frontend start. Do not wire
`/health/providers` to a restart policy.

### Capacity model

Two dials, both optional in `config.toml`:

- `database_pool_max_size` (default 10) — pooled Postgres connections. It must
  fit the database `max_connections` budget shared with the job workers.
- `http_max_concurrent_requests` (default `2 × database_pool_max_size`) — global
  edge concurrency limit. Requests beyond it queue in the router instead of
  occupying blocking-pool threads; every surface also carries a timeout (BFF
  15 s, REST reads 30 s, OpenData files 60 s, admin mutations 30 s).
- `database_connection_timeout_seconds` (default 5) and
  `database_statement_timeout_seconds` (default 15) bound connection acquisition
  and query runtime, so an exhausted or runaway query cannot pin a request.
  The statement timeout guards the request path; the background maintenance
  transactions (import batch writes, rollup rebuilds) lift it with
  `SET LOCAL statement_timeout = 0` so a large import batch on slow storage can
  never be cancelled (see [plan 172](plans/172_hamburg_import_statement_timeout_plan.md)).

### Rebuilding the rollups

The hourly and daily tables (`measurement_hourly`, `measurement_daily`) and the per-channel
`measurement_channel_bounds` aggregate are maintained by the `measurement_rollup` job. While
`measurement_rollup_state.backfilled` is `FALSE` the analytics read `measurements` directly (slower,
correct) and the job recomputes the rollups; when a full backfill completes it flips the flag and the
analytics switch to the rollups.

**Trigger a rebuild** by clearing the flag:

```sql
UPDATE measurement_rollup_state SET backfilled = FALSE WHERE id = 1;
```

The job runs every 15 minutes by default (`measurement_rollup_cron`). A tick that finds a run in
progress is **skipped, not queued**: the rebuild starts at the next tick after that run finishes, so up
to ~15 minutes later. With `scheduled_jobs_enabled = false` the job never runs on its own — the
statement has no effect until the backend restarts.

#### Clearing the flag is not always enough

The backfill **upserts**. It never deletes, so anything that is stored under a key the new computation
no longer produces survives the rebuild:

- **Bucket keys changed** (a moved bucket edge, a changed station timezone, a different
  `resolution_seconds` derivation): the old rows stay under their old
  `(channel_id, resolution_seconds, local_date[, local_hour])` key and the read path sums them alongside
  the new ones. Truncate as well.
- **Raw measurements were deleted or reloaded**: the buckets of the removed rows have nothing to
  overwrite them. Truncate as well.
- **The previous backfill was interrupted** (failed, cancelled, or the container was killed): the job
  derives its range from `measurement_channel_bounds`, which the interrupted run already filled up to
  its last committed chunk — the retry therefore covers only `[min, last committed]`, succeeds, and
  flips the flag to `TRUE` with the rest of the history unaggregated. Truncate
  `measurement_channel_bounds` too, or the undercount is permanent.

So for anything but "the aggregation changed but its keys did not":

```sql
-- 1) stop the read path first, so the truncate below cannot be observed as zeros
UPDATE measurement_rollup_state SET backfilled = FALSE WHERE id = 1;
-- 2) give every backend process time to notice (the readiness answer is cached for 5 s,
--    see plan 188), then empty the derived tables
SELECT pg_sleep(10);
TRUNCATE measurement_hourly, measurement_daily, measurement_channel_bounds;
```

The order matters: truncating **before** the ready flag has expired leaves a window in which the
analytics still read the (now empty) rollups and answer with zeros.

#### While it runs

- The numbers stay correct: every rollup-backed read falls back to `measurements` once the flag is
  `FALSE`.
- Totals stay correct but the graphs are slower, and on a large history noticeably so. The job lifts the
  statement timeout for its own transactions (see the capacity model above).
- While `measurement_channel_bounds` is empty, the per-channel native width is unknown, so the graphs are
  served at the **requested** width instead of the source's native one — the "daily source showing
  hourly buckets" shape that #74 fixed. It heals channel by channel as the backfill proceeds.
- There is **no progress indicator**: the `jobs` row tells you the run is alive (`heartbeat_at`) and the
  log shows start/finish/failure only. The chunk loop logs nothing, so do not wait for a percentage.

#### Widths

A full backfill fills `resolution_seconds` only for channels whose width is still `NULL`, and the bounds
upsert keeps the coarser of the two (`GREATEST`) — an existing width is never lowered. `resolution_widths_filled`
therefore needs no separate reset, but a plain `UPDATE` rebuild re-derives **no** existing width. If a
channel's native width itself changed, truncate `measurement_channel_bounds` (the rows are then recreated
from the raw data).

#### Verify it finished

```sql
-- 1) the state row: the backfill is done, and the width fill is not pending
SELECT backfilled, resolution_widths_filled FROM measurement_rollup_state WHERE id = 1;  -- t | t
```

`resolution_widths_filled = false` only means the one-time width fill is still outstanding — it re-arms
itself on the next refresh and `true` does not prove that every channel has a width (a fill that matched
no row still sets it). Check the widths directly:

```sql
-- 2) every channel that has measurements also has bounds, and every bounds row has a width
SELECT (SELECT count(DISTINCT channel_id) FROM measurements) AS channels_with_data,
       (SELECT count(*) FROM measurement_channel_bounds)     AS bounds_rows,
       (SELECT count(*) FROM measurement_channel_bounds WHERE resolution_seconds IS NULL) AS without_width;
```

`bounds_rows` must reach `channels_with_data` and `without_width` must be `0`. A bare
`WHERE resolution_seconds IS NULL` count is not enough — an empty table also returns `0`.

```sql
-- 3) the rollups add up to the raw data, in both directions; both queries must return no rows
SELECT channel_id, SUM(total) FROM measurement_daily GROUP BY channel_id
EXCEPT SELECT channel_id, SUM(value) FROM measurements GROUP BY channel_id;

SELECT channel_id, SUM(value) FROM measurements GROUP BY channel_id
EXCEPT SELECT channel_id, SUM(total) FROM measurement_daily GROUP BY channel_id;
```

`measurement_daily` holds one row per channel, resolution and local day, so sum per channel (not a bare
`count(*)`, which says nothing without an expected value). If a channel legitimately has rows at more
than one resolution, compare one resolution at a time.

Finally one API call that actually **reads the rollups**. `resolution=day` on the week timeframe is
served from `measurement_daily`; `resolution=hour` would fall back to `measurements` and prove nothing.
Pin the window with `as_of` so the comparison across two runs covers the same data:

```bash
curl -s "http://localhost:8080/api/bff/station-detail/<station id>/graphs/week?resolution=day&as_of=2026-01-05T00:00:00Z" \
  | jq '.resolution, .current[0:3]'
```

## Contributing

Contributions are welcome. See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the
repository layout, how to implement a new data-source adapter, and the workflow
+ gates every change must pass ([`agents.md`](agents.md)). Work is planned and
tracked in the numbered documents under [`plans/`](plans).

## License

Bike-Counter is licensed under the [Apache License 2.0](LICENSE).
