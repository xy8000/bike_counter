# 196 — Re-design the map station popup (padding, icon tile, 44 px link, mobile width)

Status: implemented on `fix/station-popup-redesign` (issue #90)

## Problem

The station popup that opens above a marker is rendered inside MapLibre's own DOM:
`MapView.tsx` builds the body and `.maplibregl-popup-content` (in `index.css`) draws
the card. The operator's complaint — *"Buttons ohne padding am Rand, zu kleine Icons
… Minimalistisch, aber mobile mitdenken"* — was three box-model defects and one
missing layout:

1. **The card had no inset at all.** The issue assumed MapLibre's vendor default
   (`padding: 15px 10px`) was the only inset. Measuring the built app shows it is
   **0 px**: `maplibre-gl.css` is imported into the `vendor` layer, and Tailwind's
   preflight (`*, ::before, ::after { padding: 0 }`) lives in the later `base`
   layer, so the vendor padding never applied. The 32 px tile therefore sat flush
   against the card's 3 px corner, which is what reads as "clipped".
2. **The trailed detail link was a 14×14 px hit area** with a 14 px glyph, no
   padding and no focus ring — the only affordance that says the popup opens a
   page, and the smallest target in the card.
3. **No vertical rhythm and a 12 px title.** The body had `gap-1.5`, the chip
   `mt-1`, and the title inherited `.maplibregl-map { font: 12px/20px }`, so the
   title, the description and the chip were the same size.
4. **No mobile layout.** `w-72` (288 px) with `max-w-full` and no viewport clamp,
   no line cap on the name.

## What changed

### Card surface — `frontend/src/index.css`

```css
.maplibregl-popup-content {
  background: var(--popover);
  color: var(--popover-foreground);
  box-shadow:
    inset 0 0 0 1px var(--border),   /* hairline as an inset ring: costs no width */
    0 1px 2px rgb(0 0 0 / 0.4),
    0 12px 32px rgb(0 0 0 / 0.45);
  border-radius: var(--radius);      /* 10px, the app's card radius */
  padding: 0;                        /* the body owns its 16px inset now */
}
```

The rule stays unlayered, so it outranks the `vendor` layer (including
MapLibre's per-anchor `border-radius: 0` resets) and Tailwind's preflight.
`background: var(--popover)` is untouched — `e2e/dark-mode.spec.ts` measures
that element's luminance.

### Body — `StationPopupBody` (`frontend/src/features/map/MapView.tsx`)

| Element | Before | After |
| --- | --- | --- |
| body | `flex w-72 max-w-full flex-col gap-1.5` | `station-popup flex w-72 max-w-[calc(100vw_-_1.5rem)] flex-col gap-3 p-4` |
| row | `flex items-start gap-2` | `flex items-start gap-3` |
| tile | `h-8 w-8 shrink-0 rounded border object-cover` | `h-10 w-10 shrink-0 rounded-md border bg-muted object-cover` |
| title | `min-w-0 break-words font-medium leading-snug text-foreground` | `line-clamp-2 min-w-0 break-words text-sm leading-snug font-semibold text-foreground hover:underline` |
| chip | `Badge variant="secondary"` + `mt-1` | `Badge variant="outline"` + `mt-1.5 bg-muted/60 text-foreground` |
| description | `text-xs leading-snug text-muted-foreground` | `text-xs leading-relaxed text-muted-foreground` |
| detail link | bare `Link`, `inline-flex shrink-0 items-center text-primary`, `<ExternalLink className="h-3.5 w-3.5" />` | `Button asChild variant="ghost" size="icon"` + `-mt-1 -mr-1 size-11 shrink-0`, `<ExternalLink className="size-4" />` |
| skeletons | `h-8 w-8 rounded border`, `mt-1` | `h-10 w-10 rounded-md border`, `mt-1.5` |

The detail link keeps its `aria-label`/`title` of `Open detail page` (the sidebar
overview uses the same name and both specs locate it by it) and gains
`aria-describedby` pointing at the title link's `id`
(`station-popup-title-<station id>`), so a screen reader announces
"Open detail page, <station name>". `-mt-1 -mr-1` moves its 44 px box to a 12 px
visual inset while the hit box stays fully inside the card's 16 px padding.

Structure, `data-testid`s, the `<img>` (alt `""`), the `N channels` text and both
link targets are unchanged.

### Tests

- `frontend/src/features/map/MapView.test.tsx` — two new cases pin the class
  contract (16 px inset + viewport clamp, 40 px tinted tile, `size-11` target with
  a 16 px glyph, outline chip, `line-clamp-2`, the `aria-describedby` wiring).
  jsdom has no layout, so the rendered pixels are pinned in e2e.
- `frontend/e2e/responsive.spec.ts` — a new block measures the popup at
  320×568, 360×800 and 390×844 on the seeded 39-character station
  ("Kanalpromenade Abschnitt 1 (Dingstiege)", isolated on the map): 12 px screen
  margin, 16 px body inset, 40×40 tile, 44×44 target inside the card, 10 px
  radius, `padding: 0`, inset hairline, 14 px/two-line title and no horizontal
  page scroll. Locators are scoped to `.station-popup`.
- `frontend/e2e/map.spec.ts` and `frontend/e2e/dark-mode.spec.ts` need no change —
  every locator they use still exists; both specs were re-run against the new
  build in the sandbox (see Verification).

## Mobile numbers (measured, Chromium 159 headless, mocked BFF)

Card = `min(18rem, 100vw − 24px)`. Measured with the built app, dark scheme:

| Viewport | Card x | Card width | Left/right margin | Body padding | Tile | Target | Glyph | Title |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 320×568 | 16 | 288 | 16 / 16 | 16 px | 40×40 | 44×44 | 16×16 | 14 px, 2 lines |
| 360×800 | 36 | 288 | 36 / 36 | 16 px | 40×40 | 44×44 | 16×16 | 14 px, 2 lines |
| 390×844 | 51 | 288 | 51 / 51 | 16 px | 40×40 | 44×44 | 16×16 | 14 px, 2 lines |
| 1280×800 | 496 | 288 | — | 16 px | 40×40 | 44×44 | 16×16 | 14 px, 2 lines |

Same measurement on `origin/main` for comparison: card radius 3 px, body padding
0 px, tile 32×32, target 14×14, title 12 px, no clamp — i.e. every child sat flush
against the card edge (`insetLeft 0`, `topEdge 0`, `bottomEdge 0`).

Known limitation (unchanged): MapLibre anchors the popup at the marker and does not
clamp it to the viewport. The click-to-open flow centres the station, so the
margins above hold; panning with the popup open can still push it to the map edge.

## Verification

Local gates (this worktree, `frontend/`):

```
npx prettier --check src e2e        # All matched files use Prettier code style!
npx tsc -p tsconfig.json --noEmit   # clean
npx tsc --ignoreConfig --noEmit --skipLibCheck --module esnext \
    --moduleResolution bundler --target es2022 e2e/responsive.spec.ts   # clean
npm run test:unit                   # 718 tests / 94 files passed
```

Sandbox browser run (no Docker daemon here, so `make test-playwright` cannot run —
`e2e.yml` in CI covers the real Compose stack). The built SPA was served with a
mocked `/api/bff/*` and a flat placeholder style (no `tiles/map.pmtiles` exists in
this container), then driven by both the measurement script and Playwright:

- `e2e/responsive.spec.ts -g "station popup"` → 3 passed.
- `e2e/map.spec.ts -g "popup with the station name"` → 1 passed.
- `e2e/dark-mode.spec.ts -g "map popup is themed dark"` → 1 passed.

## Definition of done

- [x] The card has 16 px padding on all four sides and a 1 px `var(--border)`
      hairline with `border-radius: var(--radius)`; the background is still
      `var(--popover)`.
- [x] The icon tile is 40×40 with `rounded-md` and `bg-muted`; the skeleton uses
      the same box.
- [x] The detail link is ≥44×44 px with a 16 px glyph, hover and focus-visible
      states, and keeps its `Open detail page` name.
- [x] The title is 14 px semibold and clamps at two lines.
- [x] The channel chip is the outline variant with `text-foreground`, 6 px below
      the title.
- [x] At 320, 360 and 390 px the popup keeps ≥12 px to the screen edges, the link
      stays inside the card and the page has no horizontal scroll.
- [x] Existing `data-testid`s and accessible names preserved; unit + e2e specs
      updated.
- [x] Local gates green (Prettier, `tsc` for `src` and for the edited spec,
      `npm run test:unit`).
- [x] The Compose Playwright suite is **not** run here (no Docker daemon); `e2e.yml`
      validates it in CI.
