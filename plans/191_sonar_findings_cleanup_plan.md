# 191 — Fix the SonarCloud findings from issue #84

Status: merged as `d9ef219` (#86)

## Context

SonarCloud reported **11 open findings** on `main` (`6310204`). Issue #84 splits
them into seven real, cheap fixes (group A) and four `docker:S8431` findings
(group B) that must stay as they are because `FROM repo:tag@sha256:…` is the
deliberate convention from plan 180. This plan records both decisions: the seven
source changes below and the explicit "won't fix" rationale for the four Docker
findings, including the API calls an operator would use to close them.

Read-only query used for the list (public API, no auth):

```
GET https://sonarcloud.io/api/issues/search?componentKeys=xy8000_bike_counter&resolved=false&ps=50
```

## Findings and actions

| # | Rule | Location | Action |
| --- | --- | --- | --- |
| 1 | `typescript:S3358` | `frontend/src/features/dataSources/DataSourceDetail.tsx` (image block) | Extract the nested ternary into a statement |
| 2 | `typescript:S3358` | `frontend/src/features/dataSources/ImportStatus.tsx` (coverage badge) | Extract the tri-state mapping into a helper |
| 3 | `typescript:S1940` | `frontend/src/features/header/DatabaseStorageSection.tsx` | Replace `!(total > 0)` with `!Number.isFinite(total) \|\| total <= 0`; add a `NaN` test |
| 4 | `rust:S1612` | `backend/src/adapter/driven/postgres/measurement_repository.rs` | Closure → `PoisonError::into_inner` method reference |
| 5 | `typescript:S5906` | `frontend/src/features/dataSources/ImportHistory.test.tsx` | `expect(localStorage).toHaveLength(0)` |
| 6 | `typescript:S5906` | `frontend/src/features/dataSources/ImportHistory.test.tsx` | `expect(sessionStorage).toHaveLength(0)` |
| 7 | `typescript:S6772` | `frontend/src/features/dataSources/ImportHistory.tsx` | Make the `Rows per page` spacing explicit |
| B1–B4 | `docker:S8431` | `backend/Dockerfile:4,33`; `frontend/Dockerfile:4,16` | **Won't fix** — deliberate tag + digest pin (below) |

## Per-finding changes

1. **`DataSourceDetail.tsx` — nested ternary (S3358).** The large-image slot is
   now computed before `return` as `let image: ReactNode` with an
   `if`/`else if`/`else`: loaded image, failed-detail placeholder, pending
   skeleton. The three branches keep the exact same elements, classes,
   `alt`, and `data-testid="data-source-image-error"`; the JSX only renders
   `{image}`. Same precedence as before (`detail.data` wins over `detail.error`).

2. **`ImportStatus.tsx` — tri-state badge ternary (S3358).** Added a small
   `coverageState(hasFullCurrentYear: boolean | null): FeatureState` helper:
   `null` → `not-checked`, `true` → `available`, `false` → `missing`. The badge
   list calls it, so the three states stay named and readable instead of being
   nested inside the array literal. Labels and rendering are unchanged.

3. **`DatabaseStorageSection.tsx` — `!(total > 0)` (S1940).** The negation was
   load-bearing: `NaN > 0` and `NaN <= 0` are both false, so `!(total > 0)` is
   the only one of the two plain comparisons that catches `NaN`. The guard is now
   `if (!Number.isFinite(total) || total <= 0) return 0`, which is explicit about
   the two cases and keeps the rule and the NaN behaviour. A new unit test feeds
   `table_size_bytes: Number.NaN` through the component (JSON cannot carry NaN,
   so the fake response returns the parsed object directly) and asserts the share
   is `0 %` and the bar width is `0%`, never `NaN%`.

4. **`measurement_repository.rs` — needless closure (S1612).** Imported
   `PoisonError` from `std::sync` and replaced
   `unwrap_or_else(|error| error.into_inner())` with
   `unwrap_or_else(PoisonError::into_inner)`. The poisoned-lock recovery (and its
   TTL-bounded reasoning) is unchanged.

5. **/ 6. `ImportHistory.test.tsx` — generic length assertions (S5906).** Changed
   `expect(localStorage.length).toBe(0)` / `sessionStorage.length` to
   `expect(localStorage).toHaveLength(0)` / `expect(sessionStorage).toHaveLength(0)`.
   Same assertion, better failure reporting.

7. **`ImportHistory.tsx` — ambiguous JSX spacing (S6772).** The `Rows per page`
   text is now explicitly followed by `{' '}` before the `<select>`, instead of
   relying on how JSX trims the newline. The surrounding markup, the flex
   `gap-2` spacing and every class are untouched, so the rendered layout and the
   accessible name (`aria-label="Rows per page"`) stay the same.

## Deliberate won't fix: four `docker:S8431`

`backend/Dockerfile:4,33` and `frontend/Dockerfile:4,16` use
`FROM repo:tag@sha256:…`. Dropping the tag would hide which base stream is
intended; dropping the digest would make the build non-reproducible. Plan 180
decision 4 chose both halves for exactly that reason, so the finding is a false
positive for this repository. No Dockerfile is changed.

The four current SonarCloud issue keys are:

| Key | File:line |
| --- | --- |
| `AaIoNBhY3dePIV2HSC9c` | `backend/Dockerfile:4` |
| `AaIoNBhY3dePIV2HSC9d` | `backend/Dockerfile:33` |
| `AaIoNBiF3dePIV2HSC9e` | `frontend/Dockerfile:4` |
| `AaIoNBiF3dePIV2HSC9f` | `frontend/Dockerfile:16` |

### Exact SonarCloud calls (documented, not executed)

These calls are **not run by this change**. The unauthenticated public API can
only read; commenting needs a token and transitioning to `wontfix` needs the
`Administer Issues` permission. The operator runs them (or clicks "Won't fix" in
the UI after reading the comment):

```bash
export SONAR_TOKEN='<token with Browse + Administer Issues>'
SONAR=https://sonarcloud.io/api/issues

WONTFIX_TEXT="Won't fix: FROM repo:tag@sha256:… is deliberate (plan 180 / plan 191). The tag keeps the base version readable; the digest keeps the build reproducible. Dropping either half loses a property the operator asked for."

for issue in \
  AaIoNBhY3dePIV2HSC9c \
  AaIoNBhY3dePIV2HSC9d \
  AaIoNBiF3dePIV2HSC9e \
  AaIoNBiF3dePIV2HSC9f
do
  # 1. Leave the rationale on the issue.
  curl -sS -X POST "$SONAR/add_comment" \
    -H "Authorization: Bearer $SONAR_TOKEN" \
    --data-urlencode "issue=$issue" \
    --data-urlencode "text=$WONTFIX_TEXT"

  # 2. Transition it to WONTFIX.
  curl -sS -X POST "$SONAR/do_transition" \
    -H "Authorization: Bearer $SONAR_TOKEN" \
    --data-urlencode "issue=$issue" \
    --data-urlencode "transition=wontfix"
done
```

(`-u "$SONAR_TOKEN:"` with an empty password is the equivalent basic-auth form.)

## Verification

Run in this worktree on branch `chore/sonar-findings`:

- `cargo fmt --manifest-path backend/Cargo.toml --check` — clean
- `cargo clippy --manifest-path backend/Cargo.toml --quiet --all-targets -- -D warnings` — clean
- `cargo test --manifest-path backend/Cargo.toml --quiet adapter::driving::rest::tests` — **173 passed**, 0 failed, 839 filtered out
- `npx prettier --check src e2e` (frontend) — all files clean
- `npx tsc -p tsconfig.json --noEmit` — clean
- `npm run test:unit` — **94 test files, 716 tests passed**

Not verifiable in this container: the Postgres repository tests that spin up a
Docker testcontainer (no Docker daemon here), so `make test` / `make coverage`
are not claimed. The SonarCloud re-scan that confirms the seven findings are gone
runs in CI on the branch; it was not run here because this change is commit-only
(no push, no PR).

## Definition of done

- [x] Seven group-A findings fixed in source (1–7 above)
- [x] `DatabaseStorageSection` still turns a `NaN` total into `0 %` / a zero-width bar, covered by a unit test
- [x] No behaviour, payload or rendered-output change in the touched components
- [x] Backend fmt + clippy (`-D warnings`) + REST tests green
- [x] Frontend Prettier + `tsc --noEmit` + unit tests green
- [x] The four `docker:S8431` findings documented as deliberate won't-fix, with the exact API calls, in this plan and in plan 180
- [x] No push, no PR, no issue comment, no SonarCloud mutation

## Out of scope

- Raising the Sonar quality gate or changing its conditions
- Executing the SonarCloud transitions (operator decision; needs a token)
- Any refactor the rules do not require
- Dockerfile changes (the tag+digest pin stays)
