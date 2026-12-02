import { expect, test, type Page } from '@playwright/test'
import { SEARCH_PLACEHOLDER, dialogOverflow, innerOverflow, mapMarkers, openMap } from './helpers'

/// The narrowest phone viewport the app targets (iPhone SE class). At 320 px the
/// dialog is 288 px wide with `p-6`, i.e. a 238 px content box — narrow enough
/// that any descendant which cannot shrink overflows it.
const PHONE_320 = { width: 320, height: 760 } as const

/// The search trigger at phone width: the wide `Search counting stations…`
/// button is `hidden sm:flex`, the phone variant is an icon button whose
/// accessible name is the bare label.
const PHONE_SEARCH_TRIGGER = 'Search counting stations'

/// Opens the station-detail page for the first positioned station — the page
/// that renders the Bike-Trends settings dialog.
async function openStationDetail(page: Page): Promise<void> {
  await openMap(page)
  await mapMarkers(page).first().click()
  await expect(page).toHaveURL(/[?&]station=[^&]+/)
  const stationId = new URL(page.url()).searchParams.get('station')
  await page.goto(`/stations/${stationId}`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('button', { name: 'Calculation settings' })).toBeVisible()
}

/// Regression guard for the `min-width: auto` bug class of #92: a dialog whose
/// content does not fit is sliced off at its right edge instead of shrinking,
/// because `overflow-y: auto` hides the surplus. The dialog's own rect stays
/// correct, so a bounding-box assertion cannot see it — only `scrollWidth`.
test.describe('dialogs fit a 320 px viewport', () => {
  test.use({ viewport: PHONE_320 })

  test('the version dialog does not overflow horizontally', async ({ page }) => {
    await page.goto('/', { waitUntil: 'domcontentloaded' })

    await page.getByRole('button', { name: 'Show versions' }).click()
    const dialog = page.getByRole('dialog')
    await expect(dialog.getByRole('heading', { name: 'Versions' })).toBeVisible()

    // Both values render (the backend one auto-retries until the request lands).
    const values = dialog.locator('dd')
    await expect(values).toHaveCount(2)
    await expect(values.last()).toHaveText(/^v\d+\.\d+\.\d+$/)

    expect(await dialogOverflow(dialog)).toBeLessThanOrEqual(0)

    // Each value stays inside the dialog's padding box (320 - 16 margin - 1
    // border - 24 padding = 279 px).
    const rightEdges = await values.evaluateAll((elements) =>
      elements.map((element) => Math.round(element.getBoundingClientRect().right)),
    )
    expect(rightEdges.every((right) => right <= 320 - 16 - 1 - 24)).toBe(true)
  })

  test('the search dialog does not overflow horizontally, with and without a filter', async ({
    page,
  }) => {
    await page.goto('/', { waitUntil: 'domcontentloaded' })

    await page.getByRole('button', { name: PHONE_SEARCH_TRIGGER }).click()
    const dialog = page.getByRole('dialog')
    const input = dialog.getByPlaceholder(SEARCH_PLACEHOLDER)
    await expect(input).toBeVisible()

    // Wait for the station list: the transient "Loading stations…" row must be
    // gone and real result rows rendered, so the widest content (a long station
    // name, the metadata line) is in the DOM when the measurement runs.
    await expect(
      dialog
        .locator('li')
        .filter({ has: page.locator('button') })
        .first(),
    ).toBeVisible()

    expect(await dialogOverflow(dialog)).toBeLessThanOrEqual(0)

    // The list is its own scroll container: a horizontal surplus there never
    // reaches the dialog's `scrollWidth`, so it needs its own assertion.
    expect(await innerOverflow(dialog, 'div.overflow-y-auto')).toBeLessThanOrEqual(0)

    // Typing renders the extra "Clear filter" button in the filter row — the
    // narrowest state of that flex line.
    await input.fill('a')
    await expect(dialog.getByRole('button', { name: 'Clear filter' })).toBeVisible()

    expect(await dialogOverflow(dialog)).toBeLessThanOrEqual(0)
    expect(await innerOverflow(dialog, 'div.overflow-y-auto')).toBeLessThanOrEqual(0)
  })

  // Deferred to #89, which owns `SettingsDialog.tsx`: its
  // `span.whitespace-nowrap` ("Exclude new stations from trends",
  // SettingsDialog.tsx:196) measures 234 px inside a 314 px flex row, so the
  // dialog renders 340 px of content in its 286 px box. Dropping that class
  // restores `scrollWidth == clientWidth == 286` (measured). Flip this
  // `test.fixme` to `test` once #89 has landed.
  test.fixme('the settings dialog does not overflow horizontally', async ({ page }) => {
    await openStationDetail(page)

    await page.getByRole('button', { name: 'Calculation settings' }).click()
    const dialog = page.getByRole('dialog')
    await expect(dialog.getByRole('heading', { name: 'Bike-Trends settings' })).toBeVisible()

    expect(await dialogOverflow(dialog)).toBeLessThanOrEqual(0)
  })
})
