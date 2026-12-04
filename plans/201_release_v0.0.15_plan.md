# 201 — Release v0.0.15

Status: released — tag `v0.0.15` published, images verified

## Scope

Two PRs on top of `v0.0.14` (`2b148e1`): a startup-maintenance window (#102) and the
measurement-row rewrite it exists to protect (#103). **This release contains schema migrations
V33–V35 and a breaking REST change.** No new endpoint, no other API change.

## What is in it

| PR | Plan | What it does |
| --- | --- | --- |
| #102 | 199 | The backend binds its listener *before* running migrations and answers `/api/v1/maintenance` while they run; every data route answers **503 + `Retry-After: 5`** until the real router is published. The SPA loads, switches to a maintenance page, names the running step and shows when it was last validated (a real `SELECT 1` round trip every 2 s), and returns to the requested route by itself. A failed migration keeps the gate closed, shows the failed step, and exits non-zero after 30 s. |
| #103 | 200 | Three migrations slim the measurement row: `V33` drops the redundant overlap index, `V34` adds a `bigint` identity column (full table rewrite), `V35` swaps it for the primary key and drops the UUID id. |

## Operator-visible behaviour changes

- **A maintenance page instead of an error screen.** During a migration the UI shows the step
  list, the running step, and "updated X s ago"; it returns by itself when the window ends.
  `/health` and `/health/live|ready|providers` stay answerable.
- **`GET /api/v1/measurements/{id}` takes an integer**, not a UUID, and the `id` field of both
  measurement DTOs is now a number. Any external consumer that passes a UUID gets a **400**;
  previously returned UUID ids no longer resolve. The frontend does not call this endpoint.

## Migrations — read this before deploying

- **Free disk: ~30 GB.** `V34` holds the old heap, the new heap, rebuilt indexes and WAL at the
  same time. If the volume fills, the transaction rolls back cleanly and the window reports the
  failed step — the table is intact, but the container exits and restarts.
- **`V33` drops an index.** The overlap guard then runs a backward scan on
  `measurements_channel_timestamp_resolution_key`, filtered on `resolution_seconds`. For a
  channel with one resolution this is unchanged; for a channel that switched resolution it
  reads proportionally more index entries (measured: 6 buffers / 0.03 ms → 152 buffers /
  1.05 ms on a synthetic 100-day channel).
- **`V35` is one-way.** It drops the UUID ids for good. There is no backup step in the code:
  whoever wants a restore point takes one before the window.
- **No `CONCURRENTLY`.** Refinery runs each file in one transaction; the window is what makes the
  `ACCESS EXCLUSIVE` locks acceptable. `lock_timeout = 10 s` on the migration connection turns a
  blocked lock into a visible failure instead of a queued `ACCESS EXCLUSIVE` that freezes every
  reader.
- **Expected duration** on ~48 M rows: minutes, not hours. The maintenance page shows the real
  progress; the log lines record each step's duration.

## Version bump

`backend/Cargo.toml` + the first-party `Cargo.lock` entry, `frontend/package.json` + both
top-level `package-lock.json` fields, both image tags in `docker-compose.yml`, README, the
`VersionDto` example, the release workflow doc block. Plans 199 and 200 now read
`Status: merged as <sha> (#pr)`.

## Verification

- Local: `cargo build --all-targets`, `cargo fmt --check`, clippy `-D warnings`, the non-DB test
  subsets, frontend `prettier --check`, `tsc --noEmit`, `npm run test:unit`, `./scripts/audit.sh`,
  `actionlint`.
- `V33`–`V35` were applied against a real PostgreSQL 17 on an empty and on a 300 000-row
  database: ids `1..300000`, no duplicates, unique constraint (`23505`) and overlap trigger
  (`23514`) still reject, a second refinery run applies 0, and a manual re-run of `V35` aborts
  via its guard.
- CI on the release PR must be fully green before it merges; `main`'s run for the merge commit
  must be green before the tag is pushed.

## Definition of done

- [x] every version string says `0.0.15`
- [x] plans 199 and 200 say merged, with their squash SHAs
- [x] the release-prep PR is green and merged — #104, squash `af00a57`
- [x] `main`'s CI for the merge commit is green — run `47187444125`
- [x] annotated, signed tag `v0.0.15` pushed
- [x] images verified against the registry (`0.0.15` == `latest`, both architectures)

## Outturn

| | |
| --- | --- |
| Merge commit | `af00a572d8c3aea6bf4d42a43064cbbbf9451a27` (#104) |
| Tag | `v0.0.15`, annotated and signed (`Xy8000_Agent_Hermes`) |
| Release run | `47188427766`, success — audit, backend, frontend, GitHub release |
| GitHub release | published 2026-12-03T21:42:20Z, not draft, not prerelease |
| Backend image | `sha256:d03e200da92273b5f3165677d9fa67ec2e28b52ff95fc571cae2416e92f31c14` |
| Frontend image | `sha256:6c8426fbc6e0c342cf0598a3138a1c97235a85a8bce33995ad4b4e56b347b6bb` |

Both `0.0.15` and `latest` resolve to the digest above, `amd64` + `arm64` present for both
images (`scripts/verify-image-digests.py`, exit 0).

The maintenance window is exercised on the first boot after this tag: V33–V35 run before the
services are published, and the SPA shows the maintenance page while they do. That boot has not
been observed here — it happens on the operator's instance, which is not reachable from this
container.

## Out of scope

- Partitioning and retention (own feature; they will change `measurements` again).
- Removing the measurement id from the REST contract (possible follow-up; the frontend does not
  use it).
- The four `docker:S8431` Sonar findings (wontfix, see plans 180/191).
