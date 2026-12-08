# 202 — Busiest weekday as a per-day figure (occurrence count in the graphs payload)

Status: implemented

## Why

The *Busiest weekday* key-fact box printed `31.130 bikes` for one weekday: that is the
**sum over every occurrence that weekday has in the selected window** (48 Wednesdays in
`2026-01-01 .. 2026-12-08`), not a day's traffic. The aggregate is right for its own
purpose — `WeekdayTotal` is documented as a per-window sum and the Weekdays radar chart
plots exactly that — but the box asserted a single-day quantity, and the payload carried
no denominator the frontend could divide by (`types.ts` had `{ weekday, total }`).

## Change

Backend (additive, no repository SQL touched — `sum_weekdays_by_channel` /
`weekday_totals` keep their summed semantics, as #106 requires):

1. `WeekdayTotal` (`core/domain/measurements/repository_port.rs`) gains `days: u32`, the
   number of that weekday's local days the `total` aggregates, plus
   `mean_per_day() -> Option<i64>` (rounded half-up; `None` when `days == 0`).
2. `weekday_totals` (`graphs.rs`) counts the distinct local dates it sums per weekday and
   **drops the incomplete current local day** (`incomplete_local_day`) from both the sum and
   the count, so the divisor is the day set of the summand and no weekday is diluted by a
   half-counted day. Exception, because dropping it would delete the weekday instead of
   de-diluting it: a weekday whose only occurrence in the window is the running day keeps
   it (the week view on its first day).
3. The wide-bucket path (custom ranges, `week`/`month`/`quarter` buckets) reads the daily
   rollup, which exposes no per-day rows: `weekday_occurrences` counts the window's local
   calendar days per weekday, and `fold_weekdays` / `weekday_groups_by_channel` attach
   that count.
4. `WeekdayTotalDto` gains `days` (utoipa schema, example 48) — the wire change is
   additive, an older client ignores it, a new client on an old payload falls back.
5. `plans/80_…` corrected: the sentence claiming `weekday_radar` is "already correct for
   every timeframe" is what hid the defect.

Frontend:

6. `WeekdayTotal` (TS) gains `days?: number`; `KeyFacts.computeKeyFacts` ranks weekdays by
   the per-day figure and prints `649 bikes/day · 48 Wednesdays` under
   `Busiest weekday (average)`; without a day count it falls back to
   `… bikes in range` (a labelled total, never a bare bike count).
7. `e2e/detail.spec.ts` asserts the detail line's form (per-day value + denominator).

## Deliberately unchanged

- The Weekdays radar (aggregate and per-channel) keeps plotting ranged sums; only the
  key-fact derivation divides. The label question ("average per weekday" vs "total per
  weekday in range") stays with the operator.
- `Busiest hour` has the same defect class and is out of scope of #106.
- No migration, no data change.

## Definition of done

- [x] Unit test over `weekday_totals` with two Wednesdays (100 + 20): `total` stays 120,
      `days` is 2, `mean_per_day()` is 60 — and it failed on the summed value before the fix.
- [x] Application test (`tests.rs`) asserts the fixture's Wednesday mean (60 over 2 days).
- [x] `days` on the utoipa schema, the BFF DTO and the TS type.
- [x] Key-fact box prints the per-day figure with its denominator; raw sum never bare.
- [x] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, backend tests
      (DB-backed `adapter::driven::postgres::*` skipped: no Docker daemon here),
      `npx tsc --noEmit`, `npm run test:unit`, `npm run format:check`, lint.
- [x] Playwright spec updated (runs in CI only — no Compose stack locally).
