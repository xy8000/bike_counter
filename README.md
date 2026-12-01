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
(`xy8000/bike-counter-backend:0.0.12`, `xy8000/bike-counter-frontend:0.0.12`)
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
releases ship as GitHub releases with matching Docker Hub tags (`0.0.12`,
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
  run finishes.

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
`measurement_rollup_state.backfilled` is `FALSE` the analytics read `measurements` directly — slower,
always correct — and the job rebuilds the rollups from scratch; when it finishes it flips the flag and
the analytics switch to the rollups.

**Trigger a rebuild** by clearing the flag:

```sql
UPDATE measurement_rollup_state SET backfilled = FALSE WHERE id = 1;
```

That is the whole procedure. The job runs every 15 minutes by default (`measurement_rollup_cron`), so
the rebuild starts on the next tick. A run that is already active ends first (`jobs` + `job_locks`),
and a failed or cancelled backfill leaves the flag `false`, so the next tick retries. The read path
falls back to `measurements` as soon as the flag is observed — within the readiness cache's 5 s
window, no restart required ([plan 188](plans/188_rollup_readiness_freshness_plan.md)).

**When to rebuild:**

- the rollup logic changed (a new aggregation, a moved bucket edge);
- raw measurements were deleted or reloaded, so the stored buckets no longer match them;
- a partial restore left the derived tables inconsistent.

In the last two cases the flag alone is not enough: the job upserts over the history
(`ON CONFLICT DO UPDATE`) and never deletes, so buckets whose raw rows are gone would survive. Clear
the derived tables first:

```sql
TRUNCATE measurement_hourly, measurement_daily, measurement_channel_bounds;
UPDATE measurement_rollup_state SET backfilled = FALSE WHERE id = 1;
```

A full backfill also re-derives every channel's native width (`resolution_seconds`), so
`resolution_widths_filled` needs no separate reset.

**While it runs** the app keeps working from `measurements`: the numbers stay correct, the graphs get
slower, and a large history makes that path noticeably slower (the job lifts the statement timeout for
its own transactions, see the capacity model above). Duration scales with history × channels; progress
is visible in the `jobs` table and in the log lines that start with `Measurement rollup`.

**Verify it finished:**

```sql
SELECT backfilled, resolution_widths_filled FROM measurement_rollup_state WHERE id = 1;  -- true | true
SELECT count(*) FROM measurement_daily;   -- one row per channel and local day
SELECT count(*) FROM measurement_hourly;
SELECT count(*) FROM measurement_channel_bounds WHERE resolution_seconds IS NULL;  -- 0
```

and one graph call that can be compared before and after the rebuild:

```bash
curl -s "http://localhost:8080/api/bff/station-detail/<station id>/graphs/week?resolution=hour" \
  | jq '.resolution, .current[0]'
```

## Contributing

Contributions are welcome. See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the
repository layout, how to implement a new data-source adapter, and the workflow
+ gates every change must pass ([`agents.md`](agents.md)). Work is planned and
tracked in the numbered documents under [`plans/`](plans).

## License

Bike-Counter is licensed under the [Apache License 2.0](LICENSE).
