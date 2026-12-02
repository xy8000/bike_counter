# 198 — Release v0.0.14

Status: released — tag `v0.0.14` published, images verified

## Scope

A patch release over the five PRs merged after `v0.0.13` (`3867956`). Four of them are
operator-reported UI defects in the Bike-Trends surface; one removes false warnings from the
release build. No migration, no schema change, no change to `/api/v1`.

## What is in it

| PR | Plan | What it does |
| --- | --- | --- |
| #91 | 194 | The header info dialog labels its storage rows by function ("Raw measurements", "Data coverage", …) instead of relation names, shows each size in an aligned column, and drops the dead-tuple/vacuum telemetry nobody acts on |
| #94 | 193 | The dependency warm-up stage in `backend/Dockerfile` no longer writes sixteen bogus `unused dependency` lines into the release log — they were an artefact of the stub build, not of the manifest |
| #95 | 196 | The map station popup gets its own padding, a 40 px icon tile, a 44 × 44 px detail target and a bordered card; at 320 px it keeps 16 px to both edges |
| #96 | 197 | Dialog content can no longer be clipped on a 320 px viewport; `VersionDialog` and `SearchDialog` are hardened, and an e2e sweep pins `scrollWidth <= clientWidth` per dialog |
| #97 | 195 | Bike-Trends settings: a period change reconciles the resolution, an impossible stored pair renders empty charts with a notice instead of data, an explicit impossible token is a **409**, and **data loads only on Apply** (Cancel discards) |

Issues closed: #89, #90, #92, #93.

## Operator-visible behaviour changes

- **Settings now needs Apply.** Changing period, dates or resolution in the dialog no longer
  touches the URL, the cookie or the graphs; `Apply` writes and refetches, `Cancel` (new)
  discards. The "Exclude new stations" switch deliberately stays immediate — it is a filter,
  not part of the period×resolution pair.
- **Impossible combinations are visible, not silent.** A stored period×resolution pair the
  source cannot serve makes every affected chart show "No data available for the selected
  period"; the period button is disabled when it offers no slot at all. An explicit impossible
  `resolution` token now returns **409** with the supported tokens instead of being clamped.
  An absent token is still clamped, so existing shared links keep working.
- **Popup and info dialog look different** (both re-designed, see #95/#91).
- **The release log is quieter** (no more sixteen false `unused dependency` lines).

## Version bump

`backend/Cargo.toml` + the first-party `Cargo.lock` entry, `frontend/package.json` + both
top-level fields of `package-lock.json`, the two image tags in `docker-compose.yml`, README
(image names and release prose), the `VersionDto` example, and the doc block of
`.github/workflows/release.yml`.

Plans 193–197 now read `Status: merged as <sha> (#pr)`.

## Verification

- Local: `cargo build --all-targets`, `cargo fmt --check`, clippy `-D warnings`,
  `adapter::driving::rest::tests`, frontend `prettier --check`, `tsc --noEmit`,
  `npm run test:unit`, `./scripts/audit.sh`, `actionlint`.
- CI on the release PR must be fully green (backend coverage, frontend coverage, Playwright,
  SonarCloud) before it merges; `main`'s run for the merge commit must be green before the tag
  is pushed.
- The tag is created **annotated and signed**; pushing it publishes `0.0.14` + `latest`
  (amd64/arm64) and the GitHub release.

## Definition of done

- [x] every version string says `0.0.14`
- [x] plans 193–197 say merged, with their squash SHAs
- [x] the release-prep PR is green and merged — #98, squash `5374328`
- [x] `main`'s CI for the merge commit is green — run `46838684876`
- [x] annotated, signed tag `v0.0.14` pushed
- [x] images verified against the registry (`0.0.14` == `latest`, both architectures)

## Outturn

| | |
| --- | --- |
| Merge commit | `5374328cdedcd1564efd9da339fa5ed120586c0e` (#98) |
| Tag | `v0.0.14`, annotated and signed (`Xy8000_Agent_Hermes`) |
| Release run | `46839153729`, success |
| GitHub release | published 2026-12-02T10:53:23Z, not draft, not prerelease |
| Backend image | `sha256:aa59d5baf244a79470326bbe81e8caa6e9270d012b9e9ab66e3ea6bc4cf490b1` |
| Frontend image | `sha256:3b222309bc708aa913a740cf480f7d51e150cda1387f021fe75f6cf3c6a8846e` |

Both `0.0.14` and `latest` resolve to the digest above, `amd64` + `arm64` present for both
images (checked with `scripts/verify-image-digests.py`, exit 0).

## Out of scope

- Any code change beyond version strings and plan status lines
- Migrations — this release has none
- The four `docker:S8431` Sonar findings (wontfix, see plans 180/191)
