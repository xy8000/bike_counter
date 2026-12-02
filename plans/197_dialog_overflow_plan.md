# 197 — Dialogs clip their content instead of shrinking it (#92)

Status: implemented — audit, hardening of `VersionDialog`/`SearchDialog`, 320 px regression
spec; `SettingsDialog` deferred to #89, `GlobalSummaryDialog` fixed in #91

## The defect

`DialogContent` is a CSS **grid** with `p-6`. Every child defaults to `min-width: auto`, so a
descendant that cannot shrink — `truncate`, `whitespace-nowrap`, a fixed-width number column —
contributes its *full* text width to the grid column's min-content size. The column grows past the
padding box, and because the content also has `overflow-y: auto` (which computes `overflow-x: auto`
too), the surplus is scrolled/clipped out of sight while the dialog's own rect stays correct:

```
DialogContent   grid, p-6          → content box 238 px at a 320 px viewport (288 - 2 border - 48 padding)
└─ <div> flex   min-width: auto    → min-content = its widest unshrinkable descendant
   └─ <span> whitespace-nowrap     → min-content = the full text width
```

No unit test can see this (jsdom has no layout) and a bounding-box assertion cannot either — only
`scrollWidth > clientWidth` on the dialog (or on a nested scroll container) fires.

## Audit at 320 × 760 px

Measured on the built SPA (`npm run build`) served from a mock `/api/bff/*` server, Chromium via
CDP at 320 × 760, `document.querySelector('[role=dialog]')`; the numbers are
`scrollWidth / clientWidth` of that element.

| Dialog | scroll / client | Clips? | Offending descendant | Fix |
| --- | --- | --- | --- | --- |
| `features/header/VersionDialog.tsx` | 286 / 286 | no | none — both values are short (`v0.0.13`); the rows are `justify-between` and the values fit | hardened this PR: `min-w-0` on `dl` + rows, `min-w-0 truncate` on the labels, `shrink-0` on the values. Layout unchanged (286/286, values still end at 279 px) |
| `features/search/SearchDialog.tsx` | 286 / 286 (also with a filter typed, so the extra “Clear filter” button renders) | no | none — the name/description `truncate` chain is complete (`Button.min-w-0` → `span.min-w-0.flex-1` → `truncate`), the action buttons wrap below `sm` | hardened this PR: `min-w-0` on the filter row, the input wrapper and the list container (that container is its own scroll box, so its surplus would never reach the dialog’s `scrollWidth`). Layout unchanged |
| `features/settings/SettingsDialog.tsx` | **340 / 286** | **yes — 54 px of content cut off** | `span.whitespace-nowrap` at `SettingsDialog.tsx:196` (“Exclude new stations from trends”, 234 px) inside the `flex items-start gap-3` row (314 px = 24 padding + 44 switch + 12 gap + 234) | **deferred to #89** (that worktree owns the file). Drop the `whitespace-nowrap` class — measured afterwards: 286 / 286, row 238 px, label wraps to 156 px. Optional second half: `min-w-0` on that row |
| `features/header/GlobalSummaryDialog.tsx` | fixed in #91 | — | — | PR #91 (`storage.spec.ts` carries the same 320 px assertion) |

Reproduce the settings case in a browser console:

```js
const d = document.querySelector('[role=dialog]')
;[d.scrollWidth, d.clientWidth]                                  // → [340, 286]
;[...d.querySelectorAll('span.whitespace-nowrap')].map(s => s.getBoundingClientRect().width) // → [234]
```

### States checked, not only the default one

- `VersionDialog`: loaded (`v0.0.13`), `Loading…`, `Unavailable` — all shorter than the loaded value.
- `SearchDialog`: loading row, result list (4 stations incl. a 54-character name and a 98-character
  description), `No stations match your search.`, and the filtered state with the “Clear filter”
  button. Stress probe: replacing a result’s name and description with 180/300 characters still
  measures 286/286 — `truncate` absorbs it.
- `SettingsDialog`: default timeframe, plus “Individual” (two date inputs, both 238 px wide) — the
  date pickers are fine; the nowrap label is the only offender.

## Systemic guard: evaluated, deliberately **not** added to `components/ui/dialog.tsx`

The obvious one-liner is `[&>*]:min-w-0` on `DialogContent`. Measured, at 320 px:

| Dialog | before | with `[&>*]:min-w-0` |
| --- | --- | --- |
| Version | 286 / 286, children 238 px | 286 / 286, children 238 px (no change) |
| Search | 286 / 286, children 286 px | 286 / 286 (no change) |
| Settings | 340 / 286, children 316 px | **327 / 286**, children 226 px |

(Measurements from `measure.mjs`-style probes in Chromium 320 × 760 against the built SPA plus a
mock `/api/bff/*`; a stash/build cycle gave the before and after runs on the same page code.)

It only reaches the *direct* children: the settings dialog's grid column does narrow (316 → 226 px),
so its boxes move, but the inner `flex` row keeps its 314 px min-content and still spills — the
dialog stays broken *and* looks different. So it changes a layout without fixing it: the rule is
rejected, and the reasoning lives as a comment on `DialogContent` instead (with the numbers).

What actually guards the class is the e2e sweep below: the invariant is per dialog, because the
`min-w-0` chain has to be authored per dialog anyway.

## What changed

| File | Change |
| --- | --- |
| `frontend/src/features/header/VersionDialog.tsx` | `min-w-0` on the `dl` and both rows, `min-w-0 truncate` on the labels, `shrink-0` on the values — a long label now ellipsises instead of widening the dialog |
| `frontend/src/features/search/SearchDialog.tsx` | `min-w-0` on the filter row, the input wrapper and the result-list scroll container |
| `frontend/src/components/ui/dialog.tsx` | doc comment on `DialogContent`: the `min-width: auto` trap, the `[&>*]:min-w-0` measurement, and the pointer to this plan. **No class change** |
| `frontend/e2e/helpers.ts` | `dialogOverflow(dialog)` and `innerOverflow(scope, selector)` — the `scrollWidth - clientWidth` probes |
| `frontend/e2e/dialog-overflow.spec.ts` | the regression spec (below) |

Not touched on purpose: `GlobalSummaryDialog.tsx`, `DatabaseStorageSection.tsx`,
`GlobalSummaryDialog.test.tsx`, `e2e/storage.spec.ts`, `e2e/header-summary.spec.ts` (#91 owns
them) and `SettingsDialog.tsx` (#89 owns it).

## The regression test

`frontend/e2e/dialog-overflow.spec.ts`, `test.use({ viewport: { width: 320, height: 760 } })`:

1. **version dialog** — opens `Show versions`, asserts both `dd` values render, then
   `dialogOverflow(dialog) <= 0` and that each value's right edge is inside the padding box
   (≤ 279 px).
2. **search dialog** — opens the phone-width search trigger, waits for real result rows, asserts
   the dialog's overflow is 0 **and** the result list's own overflow is 0; repeats both after
   typing a filter (the “Clear filter” button makes the filter row its narrowest).
3. **settings dialog** — `test.fixme`, body already written, pointing at #89. It is skipped today
   by design: this branch must not encode a known failure as a red test in a file #89 owns. #89
   flips `test.fixme` to `test` and deletes the comment.

Sensitivity check (done locally): injecting a `whitespace-nowrap` span into `VersionDialog`
makes case 1 fail with `Expected: <= 0, Received: 124` — the assertion does catch the bug class.

Local evidence, no Docker: the spec ran against the built SPA plus a mock `/api/bff/*` server in
Chromium 320 × 760 — `2 passed, 1 skipped`. The Compose Playwright stack (`make test-playwright`)
cannot run in this container (no Docker daemon); CI's `e2e.yml` is the real run.

## For #89 — exact change for `SettingsDialog.tsx`

`SettingsDialog.tsx:196`:

```diff
-            <span className="whitespace-nowrap">Exclude new stations from trends</span>
+            <span>Exclude new stations from trends</span>
```

and, so the row itself can shrink, `SettingsDialog.tsx:179`:

```diff
-        <div className="flex items-start gap-3 rounded-lg border p-3">
+        <div className="flex min-w-0 items-start gap-3 rounded-lg border p-3">
```

Measured after the first line only: `scrollWidth == clientWidth == 286`, the row 238 px wide, the
label 156 px and wrapped over two lines. Then flip the `test.fixme` in
`e2e/dialog-overflow.spec.ts` to `test` (or paste the same three lines into `settings.spec.ts`).

## Definition of done

- [x] every `DialogContent` consumer audited at 320 px, with measured `scrollWidth`/`clientWidth`
- [x] `VersionDialog` and `SearchDialog` fit at 320 px and their shrink chains are explicit
- [x] `SettingsDialog` finding recorded here and in #92 for #89 (not edited — #89 owns the file)
- [x] `DialogContent` guard evaluated with numbers and rejected for a stated reason
- [x] regression spec per dialog that compares `scrollWidth` with `clientWidth`, not bounding boxes
- [x] `npx prettier --check src e2e`, `npx tsc -p tsconfig.json --noEmit`, per-file e2e `tsc`, `npm run test:unit`
- [ ] `SettingsDialog` assertion live (after #89)
- [ ] merged
