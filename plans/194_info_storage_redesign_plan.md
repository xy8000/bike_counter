# 194 — Info dialog: storage section re-design

Status: proposed — branch `redesign/storage-section`

## Problem

The operator's verdict on the header info dialog ("Info" top right): *"so wie das
aktuell angezeigt wird passt es nicht. Ist einfach nicht stimmig."* The storage
block, read at 390 px:

- **The total appears twice**: a `Database total` row (16 GB) immediately followed by
  `16 GB in 17 tables, shares of the table total:`.
- **Every row carries the same six-part meta sentence**, including the constant
  `incl. TOAST/FSM/VM` and `0 dead` — the detail line wraps to two or three lines and
  dominates the card.
- **Separators dangle**: `·` between items means a wrapped line starts with a dot.
- **A bar contradicts its number**: `barWidth` clamps to a 2 % minimum regardless of the
  value, so a `0 %` row still paints a sliver.
- **The section header is a label, not a heading**: `Storage` has the same weight and
  colour as the field labels above it, so the block has no entry point.
- Everything is the same grey: nothing tells the reader where to look first.

## Approach

A small re-design, not a new component: same data, same test ids, same API.

1. **The total moves into the section header**, right-aligned and tabular
   (`Storage … 16 GB`). The `Database total` row and the duplicated `16 GB in 17 tables`
   caption are gone; the caption now says only `17 tables, shares of the table total.`
2. **A real row grid**: `grid-cols-[minmax(0,1fr)_auto_auto]` — name (medium, truncating
   with a `title`), size, share. Truncating the name is what keeps the two numbers in
   their columns at 320 px instead of pushing them off.
3. **The meta line shows only what deviates**: heap, index and row estimate always; dead
   tuples and the vacuum state **only when `dead_tuples > 0`**, and then in amber
   (`text-amber-700 dark:text-amber-400`). `0 dead` on every row was noise; a table that
   needs a vacuum is exactly the case where the two numbers matter.
4. **Separators belong to the preceding item** (`after:content-['·']`), so a wrapped line
   never starts with a dot — the alternative, a leading dot per item, is what made the old
   line look broken.
5. **Bars**: `h-1`, `bg-primary/80` on `bg-muted`, and no fill at all for `0 %`
   (`barWidth` returns 0 when `bytes <= 0`).
6. **One footnote** carries both the `TOAST/FSM/VM` inclusion and the "why is it still
   16 GB" answer, instead of repeating the first on every row.

Typography stays on the existing scale (`text-sm` values, `text-xs` meta) and the theme
tokens are untouched apart from the amber warning tone.

## Mobile

- Dialog stays `max-w-[calc(100%-2rem)]` with `p-6`; verified at 320 and 360 px: 23–24 px
  to both screen edges, no horizontal overflow, names truncate.
- The meta line wraps freely; because the separators trail their item, wrapping stays
  readable.
- No new interactive element, so no touch-target question; the dialog's close button is
  unchanged.

## Verification

- `npx prettier --check src e2e`, `npx tsc -p tsconfig.json --noEmit`, `npm run test:unit`.
- Unit tests updated/added: total in the header, `Database total` gone, meta split into
  parts, `12 dead` only on the offending table, `0 dead` never rendered, no bar at 0 %.
- `e2e/storage.spec.ts`: the footnote regex follows the new copy; the rest of the
  assertions (total = `formatBytes(database_size_bytes)`, shares summing to ~100 %) hold
  unchanged.
- Visual check with the built SPA against a mocked `/api/bff/storage` at 390 px dark,
  1280 px light, 320/360 px overflow probe.

## Definition of done

- [x] one number for the total, in the header
- [x] meta line only reports exceptions
- [x] no bar without a share
- [x] no dangling separators
- [x] unit tests, prettier, tsc green
- [ ] merged

## Out of scope

- Any change to what the endpoint returns or what the dialog shows besides the storage block
- Number formatting (`12.01.26`, `83.8 %` stay as they are — that is the app's German
  formatting, consistently used everywhere)
- A chart/history of the footprint over time
