# 186 - Database storage footprint in the header info dialog

Status: merged as `a4dd716` (#81)

## Problem

The header info popup (`GlobalSummaryDialog`, opened from the `Info` trigger in
[`TopBar.tsx`](../frontend/src/features/header/TopBar.tsx)) tells the operator how many
stations, channels and bikes the system has, but not **how much disk the data occupies**.
"Did my import blow up the database?" is currently only answerable with
`docker compose exec db psql -c "\dt+"` — issue #68 asks for the number in the UI.

Postgres can answer this from its catalogs: `pg_database_size(current_database())` for the
database total and `pg_total_relation_size` / `pg_relation_size` / `pg_indexes_size` plus
`pg_stat_user_tables` per relation. Nothing in `backend/src` queried `pg_*` before, so this
is new (read-only) surface, not a fix.

## Approach

### 1. Where the block lives

The `Info` dialog (not the `Tag`/versions dialog). It is where the operator pointed, and it
keeps one discoverable place for "state of the system": counting facts on top, storage
below. The versions dialog stays untouched.

### 2. Hexagonal shape: domain port + Postgres adapter + application service

| Layer | Artifact | Responsibility |
| --- | --- | --- |
| `core/domain/database_storage` | `DatabaseFootprint` / `TableFootprint` model | plain data, no SQL, no `pg_*` |
| `core/domain/database_storage` | `StorageFootprintReader` (driven port) | `fn footprint(&self) -> Result<DatabaseFootprint, DomainError>` |
| `core/domain/database_storage` | `DatabaseStorageServicePort` (driving port) | what the BFF handler may call |
| `core/application` | `DatabaseStorageService` | TTL cache (~30 s), mirroring `ProviderHealthCache` |
| `adapter/driven/postgres` | `PostgresDatabaseStorageRepository` | the only place that knows `pg_*` and `pg_class` |

The application layer never sees a catalog name: it asks the port for a footprint. The BFF
maps the footprint to `DatabaseStorageDto`.

Two catalog queries on **one** pooled connection (acquire once): the database total, then
one `pg_class`/`pg_namespace`/`pg_stat_user_tables` join ordered by total size. One combined
statement (a `CROSS JOIN` with a one-row subquery) would save a single round trip at the cost
of a NULL-filled union row when the schema has no tables, so the readability win was kept;
both statements are `relpages`/`reltuples`-backed catalog reads, so their cost is
proportional to the number of relations (15 today), not to the row count — a 3 GB
`measurements` table is as cheap to measure as an empty one. The application service caches
the assembled footprint for 30 s, so the two reads happen at most twice a minute. The
adapter returns **every** user table (a dozen rows); the presentation cut (top N + "other")
happens in the BFF DTO, so the domain stays free of UI decisions.

### 3. Why the numbers are trustworthy

- `pg_database_size` is the on-disk size Postgres itself reports (`\l+`), including heap,
  indexes, TOAST and the system catalogs of this database. It does **not** include WAL,
  other databases in the cluster, the tiles volume or the garage/S3 asset store — the
  dialog says so explicitly.
- Per-table numbers come from `pg_total_relation_size` / `pg_relation_size` /
  `pg_indexes_size`. The API exposes raw bytes, so they can be cross-checked against the
  same functions in `psql`; the pretty `\dt+` column applies `pg_size_pretty`, whose unit
  promotion differs.
- `n_live_tup`/`n_dead_tup` are estimates from the statistics collector, which is exactly
  what they are labelled as ("≈ rows").
- A role that has lost `CONNECT` (or otherwise cannot read the catalog) gets a clean `503`
  with `"This information is unavailable"` (a new `DomainError::Unavailable`), never a
  generic 500 and never a stack trace. The adapter maps SQLSTATE `42501`
  (`insufficient_privilege`) to it; any other failure stays a database error. This covers
  the database-level permission (`pg_database_size` checks `CONNECT`/`pg_read_all_stats`),
  **not** `SELECT` on a table: the relation-size functions do not check table ACLs. A role
  that merely lacks `SELECT` still gets a footprint, but `pg_stat_user_tables` returns
  `NULL` counters — shown as `dead_tuples = 0`, `last_autovacuum = NULL`, and, thanks to
  the `reltuples` fallback, still a sane row estimate.

### 4. BFF contract

`GET /api/bff/storage` — `DatabaseStorageDto`, bytes only (the frontend formats):

```json
{
  "database_size_bytes": 3650722201,
  "table_size_bytes": 3500000000,
  "table_count": 15,
  "tables": [
    { "name": "measurements", "total_bytes": 3400000000, "heap_bytes": 2100000000,
      "index_bytes": 1300000000, "row_estimate": 42000000, "dead_tuples": 0,
      "last_autovacuum": "2026-09-03T04:12:00Z" }
  ],
  "other_tables_bytes": 1200000
}
```

`tables` is the top 8 by total size; `other_tables_bytes` sums the rest, so
`sum(tables) + other_tables_bytes == table_size_bytes` and the frontend's shares of the
table total add up to 100 %. Documented with utoipa, included in the contract test.

### 5. Frontend

- `formatBytes(bytes)` in [`format.ts`](../frontend/src/lib/format.ts): binary units
  (`B`, `kB`, `MB`, `GB`, `TB`, `PB`, 1024-based), one decimal below 10 units, plain dot
  decimal. This is a human-friendly format, **not** `pg_size_pretty` (which promotes only
  at ten units of the next size): the API returns raw bytes, so a cross-check against
  `pg_database_size(...)` is possible — that is what the e2e test does.
- `formatPercent(part, total)` for the share column.
- `useDatabaseStorage()` fetches **on mount of the dialog body** — the dialog itself is
  only rendered while open (`{summaryOpen && <GlobalSummaryDialog …>}`), so nothing is
  requested on page load.
- `DatabaseStorageSection` renders: total, the table list with a share bar each
  (`measurements` visually dominating), heap/index split, `≈ rows`/`dead`/`last autovacuum`
  context per table and a one-line "why" (Postgres never shrinks a relation file).
- Loading placeholder, `Unavailable` fallback, empty state.

### 6. Tests

- Core: `DatabaseStorageService` with a fake port (cache hit, TTL expiry, error not
  cached).
- Postgres adapter: testcontainer test creating two tables and asserting the footprint
  covers them (runs in CI with Docker, like every other repository test).
- BFF: payload shape (bytes, ordering, top-N + other), the `503` unavailable path, and the
  OpenAPI contract assertion (`/api/bff/storage` + `DatabaseStorageDto`).
- Frontend: `formatBytes` boundaries, `formatPercent`, hook (success/error), section
  (loading/loaded/error/empty).
- Playwright: [`storage.spec.ts`](../frontend/e2e/storage.spec.ts) — total is a formatted
  non-zero size, `measurements` listed, shares sum to ~100 %, no request before the dialog
  opens, and an intercepted 500 renders `Unavailable` while the bikes summary stays.

### Row estimate

`n_live_tup` is the statistics collector's live count and is the number the panel shows — but it reads
`0` until the collector has an entry for the relation, which is exactly the state right after a restore
or a `CREATE TABLE` (and it was what made the first CI run fail: `ANALYZE` + 500 rows still reported 0).
The query therefore falls back to the planner's `reltuples`, which `ANALYZE` and autovacuum maintain
synchronously:

```sql
GREATEST(COALESCE(NULLIF(s.n_live_tup, 0), c.reltuples), 0)::bigint
```

Known limitation, accepted: a table that was emptied but whose last `ANALYZE`/`VACUUM` predates the
delete can still report the old `reltuples` while `n_dead_tup` shows the deletions. The alternative —
showing `≈ 0 rows` for a multi-gigabyte table after a restore — is worse for the question this panel
answers.

## Verification

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test adapter::driving::rest::tests    # no Docker needed
npx prettier --check src e2e
npx tsc -p tsconfig.json --noEmit
npm run test:unit:coverage
```

`make test-playwright` needs Docker + a built `tiles/map.pmtiles`; CI (`e2e.yml`) runs it.

## Definition of done

- [x] `GET /api/bff/storage` serves the database total and the per-table sizes in bytes.
- [x] The storage SQL lives only in the Postgres driven adapter.
- [x] A role that has lost `CONNECT` produces a `503` "unavailable", not a 500.
- [x] The `Info` dialog shows a Storage section with total, shares, heap/index split and the
      row/dead/autovacuum context; it fetches lazily on open.
- [x] `formatBytes` is unit-tested at the unit boundaries.
- [x] The OpenAPI contract test covers the new path and schema.
- [x] `frontend/e2e/storage.spec.ts` exists (CI runs it).
- [x] Backend fmt/clippy/REST tests and frontend prettier/tsc/unit-coverage gates pass.

## Verification notes

- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and
  `cargo test adapter::driving::rest::tests` (168 tests, including the new BFF payload,
  503 and OpenAPI assertions) pass locally.
- `DatabaseStorageService` (TTL cache, error not cached) runs in the no-Docker suite.
- The testcontainer test of `PostgresDatabaseStorageRepository` (`CREATE TABLE` +
  `pg_stat_user_tables`) only runs where Docker exists; it is part of CI's full
  `cargo test`.
- `npx prettier --check src e2e`, `npx tsc -p tsconfig.json --noEmit` and
  `npm run test:unit:coverage` (96 % lines) pass; the Playwright spec needs the Compose
  stack and is exercised by `e2e.yml`.

## Out of scope

- WAL size, cluster-wide size, other databases.
- The map-tiles volume and the garage/S3 asset store (files, not Postgres).
- Per-data-source attribution (all measurements share one table).
- Retention/cleanup decisions based on the reported size.
