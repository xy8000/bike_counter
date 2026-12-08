# 202 — The interface speaks English: one locale for dates, weekdays and numbers

Status: in progress

## Problem

The UI has no German string in it — 143 user-visible labels are English — but every
date, weekday and number is formatted with `LOCALE = 'de-DE'`
(`frontend/src/lib/format.ts`). The station detail page therefore prints
`Busiest weekday: Mittwoch` next to a radar whose axis says `Wednesday` for the same
day (`WeekdayRadar.tsx` hard-codes the English weekday list), and thousands are grouped
with `.` (`31.130`), which an English reader parses as a decimal.

Measured on `main` (`f6b7fc2`):

| Kind | Count |
|---|---|
| Locale-dependent formatter calls outside `format.ts` | **54** in **20** files |
| … of which `formatNumber` / `formatTimestamp` / `formatMonth` / `formatFullDate` imports | 41 in 17 files |
| … of which raw `toLocale*String(LOCALE, …)` calls | 13 in 3 files (`timeframes.ts`, `KeyFacts.tsx`, `TimeframeSettingsLabel.tsx`) |
| Formatter implementations inside `format.ts` | 4 (58 locale-dependent expressions in total) |
| One ambient `toLocaleString()` (browser locale, no `LOCALE`) | 1, `components/ui/chart.tsx` (tooltip value) |

The issue body said "58 calls in 19 files"; 58 is the total *including* the four
implementations in `format.ts`, and the file count is 21 (20 call-site files plus
`format.ts`).

## Shape

One constant decides the UI language, so the fix is one constant — with the reason
written down, because "the constant looks wrong, everyone here is German" is exactly the
change that reintroduces the defect.

- `LOCALE = 'en-GB'`: 24-hour time (`14:05`), day-month-year dates (`31/12/1998`),
  comma-grouped thousands (`31,130`) — the European ordering the German locale
  provided, without German month and weekday names.
- A doc comment on the constant state why it is pinned (English-only UI, never
  `navigator.language`) and name issue #107.
- `formatWeekday(iso, style)` in `format.ts` becomes the single source of weekday
  names; `WeekdayRadar` drops its hard-coded `['Monday', …]` array.
- The chart tooltip renders numbers through `formatNumber` instead of the ambient
  `item.value.toLocaleString()`, so a German browser cannot print German numbers
  inside an English page.

`KeyFacts.tsx` is **not** touched: issue #106 owns that file (its
`busiest_weekday` arithmetic is a separate PR). Its private `weekdayLabel` helper
already reads `LOCALE`, so it renders `Wednesday` as soon as the constant changes; the
duplicate helper can be folded into `formatWeekday` when #106 lands.

## Tests

German-output assertions in the tree, verified on `f6b7fc2`: **12 failing assertions in
9 unit-test files** (the issue said 10 in 7). Four of them are the formatter's own tests
in `src/lib/format.test.ts`; the other eight live in component tests asserting a
rendered `1.234` / `02.01.2024` string.

| File | Assertion |
|---|---|
| `src/lib/format.test.ts` | `1.234`, `1.000.000`, `dd.MM.yy`, `31.12.1998`, `31.12.1998, 14:05` (4 tests) |
| `src/features/header/GlobalSummaryDialog.test.tsx` | `/^\d{2}\.\d{2}/` |
| `src/features/settings/TimeframeSettingsLabel.test.tsx` | `Individual · 02.01.2024 – 31.03.2024` |
| `src/features/sidebar/SidebarListItem.test.tsx` | `1.500` |
| `src/features/stations/StationListItem.test.tsx` | `1.234` |
| `src/features/stationDetail/StationDetail.test.tsx` | `1.234` |
| `src/features/stationOverview/StationOverview.test.tsx` | `1.234` |
| `src/features/stationOverview/TotalBikesCard.test.tsx` | `1.234` |
| `src/features/stationsSummary/StationsSummary.test.tsx` | `1.234` |

`KeyFacts.test.tsx` needs no change: it asserts against `formatNumber` /
`formatFullDate` themselves.

e2e: the suite has **377 text locators** in 19 specs today (the issue said 359, which no
longer matches the tree; 104 `getByText`, 233 `getByRole`, 14 `getByLabel`, 6
`getByPlaceholder`, 2 `getByTitle`, 11 `toHaveText`, 7 `toContainText`). Most are English
app copy and unchanged. Three encode a German *form* and are updated:

| Spec | Change |
|---|---|
| `e2e/resolution.spec.ts` | `isDateTick` `^\d{1,2}\.\d{2}\.?$` → `^\d{2}/\d{2}$`; `isWeekdayTick` tightened to `^[A-Za-z]{3}$` (`Mon`, no dot) |
| `e2e/settings.spec.ts` | axis regex `^\d{2}\.\d{2}\., \d{2}:\d{2}$` → `^\d{2}/\d{2}, \d{2}:\d{2}$` |
| `e2e/sidebar.spec.ts` | comment only — the count parser already strips `.` and `,` |

New regression tests (fail on `de-DE`, pass on `en-GB`): `formatWeekday` long/short
names, the week-with-day axis label `Mon`, and the radar's weekday axis key.

## Gates

`npm ci`, `prettier --check` (there is no ESLint in this repo — Prettier is the lint
gate), `tsc --noEmit`, `npm run build`, `npm run test:unit`, frontend coverage. Playwright
cannot run here (no Docker daemon, no Compose stack), so the three edited specs are
type-checked individually and left to `e2e.yml`. No Rust touched, so no backend gate.

## Definition of done

- [x] `LOCALE` is `en-GB` with a comment explaining why it is pinned
- [x] Weekday names come from one formatter (`formatWeekday`), not a hard-coded array
- [x] The chart tooltip formats numbers through the shared locale
- [x] Every unit test asserting German output is updated; suite green
- [x] The three e2e specs that pin a German date form are updated and type-checked
- [x] Prettier, `tsc --noEmit`, `npm run build`, unit tests green
- [ ] PR `fix/107-ui-language-english` opened as a draft (Playwright runs in CI)
