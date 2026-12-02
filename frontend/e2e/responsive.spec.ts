import { expect, test, type Locator, type Page } from '@playwright/test'
import {
  SEARCH_PLACEHOLDER,
  SEARCH_TRIGGER_TEXT,
  mapMarkers,
  sidebar,
  sidebarBadge,
  sidebarStationItems,
  stationBoundsUrl,
  stationMarker,
  waitForMapToSettle,
} from './helpers'

const PHONE_VIEWPORT = { width: 390, height: 844 } as const
const TABLET_VIEWPORT = { width: 834, height: 1112 } as const

test.describe('phone layout (390×844)', () => {
  test.use({ viewport: PHONE_VIEWPORT })

  test('the station list starts collapsed and toggles via the floating button', async ({
    page,
  }) => {
    await page.goto('/')
    await expect(mapMarkers(page).first()).toBeVisible()

    // Map-first: the full-screen drawer is closed, so the mobile floating toggle
    // is the only way in (the mid-height handle is hidden below `sm`).
    const open = page.getByRole('button', { name: 'Show station list' })
    await expect(open).toBeVisible()
    await expect(page.getByRole('button', { name: 'Hide station list' })).toHaveCount(0)

    // Open: the drawer covers the map and shows the list + its close button.
    await open.click()
    const close = page.getByRole('button', { name: 'Close station list' })
    await expect(close).toBeVisible()
    await expect(sidebarBadge(page)).toBeVisible()
    await expect(sidebarStationItems(page).first()).toBeVisible()

    // Close: back to the map-first state.
    await close.click()
    await expect(open).toBeVisible()
  })

  test('selecting a station opens the overview inside the drawer', async ({ page }) => {
    await page.goto('/')
    await expect(mapMarkers(page).first()).toBeVisible()

    await page.getByRole('button', { name: 'Show station list' }).click()
    await sidebarStationItems(page).first().click()
    await expect(sidebar(page).getByText('Total bikes (all time)')).toBeVisible()
  })

  test('the overview "Open detailed view" footer button works inside the drawer', async ({
    page,
  }) => {
    await page.goto('/')
    await expect(mapMarkers(page).first()).toBeVisible()

    await page.getByRole('button', { name: 'Show station list' }).click()
    await sidebarStationItems(page).first().click()
    await expect(sidebar(page).getByText('Total bikes (all time)')).toBeVisible()

    // The pinned footer button is reachable inside the full-screen drawer and
    // opens the station's detail page in the same tab.
    const detail = sidebar(page).getByRole('link', { name: 'Open detailed view' })
    await expect(detail).toBeVisible()
    await detail.click()
    await expect(page).toHaveURL(/\/stations\/[0-9a-f-]+/)
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible()
  })

  test('the compact header search opens the dialog', async ({ page }) => {
    await page.goto('/')
    // The wide trigger is hidden on phones; the compact icon button (exact
    // name, unlike the wide trigger's trailing ellipsis) opens the dialog.
    await page.getByRole('button', { name: 'Search counting stations', exact: true }).click()
    const input = page.getByPlaceholder(SEARCH_PLACEHOLDER)
    await expect(input).toBeVisible()
    await input.fill('Bismarck')
    await expect(page.locator('li:has(button)').first()).toBeVisible()
  })

  test('the station detail page has no horizontal overflow', async ({ page }) => {
    await page.goto('/')
    await expect(mapMarkers(page).first()).toBeVisible()

    // Drawer → overview → detail, so the deep link is reached through the UI.
    await page.getByRole('button', { name: 'Show station list' }).click()
    await sidebarStationItems(page).first().click()
    await page.getByRole('link', { name: 'Open detail page' }).click()
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible()

    const { scrollWidth, clientWidth } = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
    }))
    expect(scrollWidth).toBeLessThanOrEqual(clientWidth)
  })
})

test.describe('tablet layout (834×1112)', () => {
  test.use({ viewport: TABLET_VIEWPORT })

  test('the drawer is expanded by default with the wide search trigger', async ({ page }) => {
    await page.goto('/')
    await expect(sidebarBadge(page)).toBeVisible()
    await expect(sidebarStationItems(page).first()).toBeVisible()

    // The mid-height pull/push handle is the tablet/desktop affordance.
    await expect(page.getByRole('button', { name: 'Hide station list' })).toBeVisible()
    // The wide search trigger is visible (not the compact icon button).
    await expect(page.getByText(SEARCH_TRIGGER_TEXT)).toBeVisible()
  })
})

/// The seeded station with the longest name (39 characters): it must wrap to two
/// clamped lines without pushing the detail target out of the card. Isolated on
/// the map (no neighbour within 0.01°), so its flag renders ungrouped.
const LONG_STATION_NAME = 'Kanalpromenade Abschnitt 1 (Dingstiege)'
const LONG_STATION_LAT = 51.9795
const LONG_STATION_LNG = 7.6632

/// The viewports the popup has to survive, with the popup's right-hand limit
/// (12 px screen margin): the smallest current phone, the Android baseline and
/// the phone the rest of this spec uses.
const POPUP_VIEWPORTS = [
  { label: '320×568', width: 320, height: 568, right: 308 },
  { label: '360×800', width: 360, height: 800, right: 348 },
  { label: '390×844', width: 390, height: 844, right: 378 },
] as const

/// Opens the map on a phone viewport and clicks the long-named station's flag.
/// The phone layout starts map-first (drawer collapsed), so the sidebar badge
/// `openMap` waits for is not on screen — wait for a marker instead.
async function openLongNamePopup(page: Page): Promise<Locator> {
  await page.goto(stationBoundsUrl(LONG_STATION_LAT, LONG_STATION_LNG, 0.002), {
    waitUntil: 'domcontentloaded',
  })
  // The map mounts only after the basemap readiness probe and the first stations
  // fetch, so its first paint is slower than a plain DOM assertion.
  await expect(mapMarkers(page).first()).toBeVisible({ timeout: 15_000 })
  // Let the initial fitBounds animation finish: the marker moves with the
  // camera, and clicking a moving element makes Playwright retry the action.
  await waitForMapToSettle(page)
  await stationMarker(page, LONG_STATION_NAME).click()

  const popup = page.locator('.station-popup')
  await expect(popup).toBeVisible()
  // The popup is anchored to the marker and moves while the marker-click
  // fly-to runs, so measure only once the camera has stopped.
  await waitForMapToSettle(page)
  return popup
}

/// The measured popup geometry at one narrow viewport: 12 px to both screen
/// edges, a 16 px inner inset, a 40 px tile, a 44×44 px detail target inside the
/// card, a 10 px card radius with no vendor padding, and a two-line title.
async function expectNarrowPopup(page: Page, right: number): Promise<void> {
  const popup = await openLongNamePopup(page)
  const card = await popup.boundingBox()
  expect(card).not.toBeNull()

  // Card surface: the padding moved to the body, the app radius applies and the
  // hairline is an inset ring (so it costs no width).
  const surface = await page.locator('.maplibregl-popup-content').evaluate((element) => {
    const style = getComputedStyle(element)
    return { padding: style.padding, radius: style.borderTopLeftRadius, shadow: style.boxShadow }
  })
  expect(surface.padding).toBe('0px')
  expect(parseFloat(surface.radius)).toBeGreaterThanOrEqual(10)
  expect(surface.shadow).toContain('inset')

  // The card keeps a 12 px margin to each side of the screen (left bound is 12).
  expect(card!.x).toBeGreaterThanOrEqual(11.5)
  expect(card!.x + card!.width).toBeLessThanOrEqual(right + 0.5)

  // The 16 px body inset: the tile's left edge sits 16 px inside the card.
  const tile = await popup.locator('img').boundingBox()
  expect(tile).not.toBeNull()
  expect(tile!.x - card!.x).toBeCloseTo(16, 0)
  expect(tile!.width).toBeCloseTo(40, 0)
  expect(tile!.height).toBeCloseTo(40, 0)

  // The detail target is 44×44 px and stays whole inside the card.
  const target = await popup.getByRole('link', { name: 'Open detail page' }).boundingBox()
  expect(target).not.toBeNull()
  expect(target!.width).toBeGreaterThanOrEqual(44)
  expect(target!.height).toBeGreaterThanOrEqual(44)
  expect(target!.x).toBeGreaterThanOrEqual(card!.x)
  expect(target!.x + target!.width).toBeLessThanOrEqual(card!.x + card!.width + 0.5)

  // The long name clamps at two lines at 14 px.
  const title = await popup.getByRole('link', { name: LONG_STATION_NAME }).evaluate((element) => {
    const style = getComputedStyle(element)
    return {
      fontSize: style.fontSize,
      clamp: style.getPropertyValue('-webkit-line-clamp'),
      lines: Math.round(element.getBoundingClientRect().height / parseFloat(style.lineHeight)),
    }
  })
  expect(title.fontSize).toBe('14px')
  expect(title.clamp).toBe('2')
  expect(title.lines).toBe(2)

  // A popup at the map edge must never widen the page.
  const { scrollWidth, clientWidth } = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    clientWidth: document.documentElement.clientWidth,
  }))
  expect(scrollWidth).toBeLessThanOrEqual(clientWidth)
}

for (const { label, width, height, right } of POPUP_VIEWPORTS) {
  test.describe(`station popup at ${label}`, () => {
    test.use({ viewport: { width, height } })

    test('keeps its screen margin, 16px inset, 40px tile and 44px detail target', async ({
      page,
    }) => {
      await expectNarrowPopup(page, right)
    })
  })
}
