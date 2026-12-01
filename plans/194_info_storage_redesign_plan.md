# 194 — Info dialog: storage section re-design

Status: proposed — branch `redesign/storage-section`

## Problem

The operator's verdict on the header info dialog ("Info" top right): *"so wie das
aktuell angezeigt wird passt es nicht. Ist einfach nicht stimmig."* Then, after a first
attempt: *"Die Size der DB ist nicht immer mittig. Die Dead-Rows interessieren mich nicht.
Auch nicht die Rows der DB. Der DB-Name ist auch nicht relevant. Eher die fachliche
Funktion. Der Nutzer sieht das hier."*

The block, as shipped in 0.0.13:

- **The total appears twice**: a `Database total` row (16 GB) immediately followed by
  `16 GB in 17 tables, shares of the table total:`.
- **Every row carries the same six-part meta sentence** — `heap …`, `index …`,
  `incl. TOAST/FSM/VM`, `≈ … rows`, `0 dead`, `autovacuum …` — which wraps to two or
  three lines and outweighs the one number the row is about. Dead tuples, row counts and
  vacuum dates are DBA telemetry, not something a reader of this dialog acts on.
- **The label is a relation name**: `measurement_channel_bounds`, `data_source_imports`.
  A reader wants to know what the space *is* ("Data coverage", "Import history"), not
  which table stores it.
- **The size does not sit in a column**: with `flex justify-between`, the size's position
  depends on the length of the name beside it, so the numbers drift row to row.
- **A bar contradicts its number**: `barWidth` clamps to a 2 % minimum regardless of the
  value, so a `0 %` row still paints a sliver.

## Approach

A small re-design, not a new component: same data, same test ids, same API.

1. **The total moves into the section header**, right-aligned and tabular
   (`Storage … 16 GB`). The `Database total` row and the duplicated caption are gone; the
   caption now says only `17 tables, shares of the table total.`
2. **Labels say what the space is, not which table holds it.** A `TABLE_LABELS` map
   (`measurements → Raw measurements`, `measurement_hourly → Hourly summaries`,
   `data_source_imports → Import history`, `measurement_channel_bounds → Data coverage`, …)
   with a humanising fallback (`some_new_table → Some new table`) so an unmapped table
   still reads as words. The raw identifier stays in the `title` attribute — available on
   hover, invisible in the layout.
3. **The technical meta line is gone entirely.** No heap/index split, no row estimate, no
   dead tuples, no vacuum date. The heap/index detail was the accounting explanation for
   "why is the size bigger than the rows"; the footnote now carries that in one sentence
   instead of on every row.
4. **Size and share have fixed widths** (`w-16`, `w-14`, both `text-right tabular-nums`),
   so both columns line up from row to row — measured in the browser afterwards: nine rows,
   **one** distinct right edge for the size column and **one** for the share column. The
   label truncates instead of pushing them out of place.
5. **Bars**: `h-1`, `bg-primary/80` on `bg-muted`, and no fill at all for `0 %`
   (`barWidth` returns 0 when `bytes <= 0`).
6. **One plain footnote**: "Space freed by deleted data is reclaimed later. WAL, other
   databases and the map tiles are not counted." No TOAST/FSM/VM vocabulary.

Typography stays on the existing scale and the theme tokens are untouched.

## Mobile — and the overflow bug behind "Screenshot zwei"

The 320 px check exposed a real bug, not a styling nit: the dialog rendered **45 px wider
than its own box** and clipped the right column. Cause: `DialogContent` is a CSS grid, and
every level of my subtree (`section → ul → li → row`) defaults to `min-width: auto`. The
truncating label therefore contributed its *full* text width to the min-content size, the
grid column grew to 283 px inside a 238 px content box, and `overflow-y: auto` clipped the
difference.

- Fix: `min-w-0` on the whole chain (`section`, `ul`, `li`, row), so the label can actually
  ellipsise. Measured after: `scrollWidth == clientWidth` (286 px) at 320 px.
- The percentage column is **hidden below `sm`**: at 320 px it cost 68 px and truncated
  every label; the proportional bar already carries that information, and the exact number
  returns as soon as there is room.
- Bars are **strictly proportional** now (no 2 % floor): the floor turned every small table
  into a stray dot that read like a bullet, and it claimed 2 % for a 0.1 % table.
- Verified at 320 / 390 / 1280 px: no overflow, one right edge for the size column, no
  clipped label.

## Verification

- `npx prettier --check src e2e`, `npx tsc -p tsconfig.json --noEmit`, `npm run test:unit`.
- Unit tests: total in the header and `Database total` gone; labels are the functional ones
  (`Raw measurements`, `Daily summaries`, `Hourly summaries`); the raw name is only a
  tooltip; **no** `heap` / `dead` / `autovacuum` text anywhere; the humanising fallback; a
  `0 %` row draws no bar (zero bytes and NaN total).
- `e2e/storage.spec.ts`: the footnote regex follows the new copy; its cross-checks
  (total = `formatBytes(database_size_bytes)`, shares summing to ~100 %) are unchanged.
- Visual check with the built SPA against a mocked `/api/bff/storage` at 390 px dark,
  1280 px light, plus a 320 px overflow probe and a column-alignment probe.

## Definition of done

- [x] one number for the total, in the header
- [x] labels describe the function, not the relation
- [x] no dead tuples, row counts or vacuum dates
- [x] size and share in fixed, aligned columns
- [x] no bar without a share
- [x] unit tests, prettier, tsc green
- [ ] merged

## Out of scope

- Any change to what the endpoint returns or what the dialog shows besides the storage block
- Number formatting (`12.01.26`, `83.8 %` stay as they are — the app's German formatting,
  used consistently everywhere)
- A chart/history of the footprint over time
- Admin-facing detail (heap/index, vacuum health) — if it is wanted, it belongs in a
  separate diagnostics view, not in a dialog an end user opens
