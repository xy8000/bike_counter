import { expect, test, type Page } from '@playwright/test'
import { mapMarkers, openMap } from './helpers'

const SETTINGS_BUTTON = 'Calculation settings'
const SETTING_LABEL = /Exclude new stations from trends/

/// Returns the local calendar date `days` days ago as `YYYY-MM-DD` — the format
/// shared by `<input type="date">` and the persisted URL. The seeded e2e data is
/// generated relative to load time, so the "Individual" range must be computed
/// relative to today instead of hardcoded dates that drift out of the rolling
/// window over time.
function daysAgo(days: number): string {
  const date = new Date()
  date.setDate(date.getDate() - days)
  const year = date.getFullYear()
  const month = String(date.getMonth() + 1).padStart(2, '0')
  const day = String(date.getDate()).padStart(2, '0')
  return `${year}-${month}-${day}`
}

/// Opens the shared station-detail page for the first positioned station and
/// returns its id.
async function openDetailPage(page: Page): Promise<string> {
  await openMap(page)
  await mapMarkers(page).first().click()
  await expect(page).toHaveURL(/[?&]station=[^&]+/)
  const stationId = new URL(page.url()).searchParams.get('station')
  expect(stationId).not.toBeNull()
  await page.goto(`/stations/${stationId}`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()
  return stationId as string
}

/// Opens the Bike-Trends settings dialogue via the page-level button.
async function openSettings(page: Page) {
  await page.getByRole('button', { name: SETTINGS_BUTTON }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog).toBeVisible()
  await expect(dialog.getByRole('heading', { name: 'Bike-Trends settings' })).toBeVisible()
  return dialog
}

/// Opens the detail page and the settings dialog, records the graphs requests
/// issued from then on, and drafts a "Last 30 days" period. Shared by the
/// draft/Apply cases so their bodies differ only in the behaviour under test.
async function openPeriodDraft(page: Page) {
  await openDetailPage(page)
  const graphsRequests: string[] = []
  page.on('request', (request) => {
    if (request.url().includes('/graphs/')) graphsRequests.push(request.url())
  })
  const dialog = await openSettings(page)
  // Only the draft/Apply interaction may add to the list from here on.
  graphsRequests.length = 0
  const period = dialog.getByRole('button', { name: 'Last 30 days', exact: true })
  await period.click()
  await expect(period).toHaveAttribute('aria-pressed', 'true')
  return { dialog, graphsRequests }
}

test('the detail-page settings button toggles the exclude-new-stations flag', async ({ page }) => {
  await openDetailPage(page)

  const dialog = await openSettings(page)
  const toggle = dialog.getByRole('switch', { name: SETTING_LABEL })
  await expect(toggle).not.toBeChecked()

  // Enabling the setting makes the header's global summary refetch with the
  // flag appended (the like-for-like total).
  const flaggedRequest = page.waitForRequest(
    (request) =>
      request.url().includes('/api/bff/global-summary') &&
      request.url().includes('exclude_new_stations=true'),
  )
  await toggle.click()
  await expect(toggle).toBeChecked()
  await expect(flaggedRequest).resolves.toBeTruthy()
})

test('the exclude-new-stations flag is stored in the URL and restored on a bare URL', async ({
  page,
}) => {
  const stationId = await openDetailPage(page)
  const dialog = await openSettings(page)
  const toggle = dialog.getByRole('switch', { name: SETTING_LABEL })
  await toggle.click()
  await expect(toggle).toBeChecked()
  await expect(page).toHaveURL(/[?&]exclude_new_stations=1/)

  // A bare URL (no settings params) restores the flag from the cookie and writes
  // it back into the URL, so a shared link carries the filter again.
  await page.goto(`/stations/${stationId}`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()
  await expect(page).toHaveURL(/[?&]exclude_new_stations=1/)

  // The dialog reflects the restored flag.
  const restoredDialog = await openSettings(page)
  await expect(restoredDialog.getByRole('switch', { name: SETTING_LABEL })).toBeChecked()
})

test('the summary-page settings button opens the same dialogue', async ({ page }) => {
  // A summary URL around the first positioned station, like summary.spec.ts.
  const response = await page.request.get('/api/bff/stations/search')
  const data = await response.json()
  const station = (data.items ?? []).find(
    (s: { latitude?: number | null; longitude?: number | null }) =>
      s.latitude != null && s.longitude != null,
  )
  if (!station) throw new Error('no positioned station for the settings e2e')
  const span = 0.002
  const params = new URLSearchParams({
    min_lat: String(station.latitude - span),
    min_lng: String(station.longitude - span),
    max_lat: String(station.latitude + span),
    max_lng: String(station.longitude + span),
  })
  await page.goto(`/summary?${params.toString()}`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('heading', { name: 'Station summary' })).toBeVisible({
    timeout: 240_000,
  })

  const dialog = await openSettings(page)
  await expect(dialog.getByRole('switch', { name: SETTING_LABEL })).toBeVisible()
})

test('the Bike-Trends setting persists across reloads', async ({ page }) => {
  await openDetailPage(page)

  const dialog = await openSettings(page)
  await dialog.getByRole('switch', { name: SETTING_LABEL }).click()

  // A fresh page reads the same value back from localStorage.
  await page.reload({ waitUntil: 'domcontentloaded' })
  const dialogAfterReload = await openSettings(page)
  await expect(dialogAfterReload.getByRole('switch', { name: SETTING_LABEL })).toBeChecked()
})

test('enabling/disabling the setting switches the example graph', async ({ page }) => {
  await openDetailPage(page)

  const dialog = await openSettings(page)
  const toggle = dialog.getByRole('switch', { name: SETTING_LABEL })

  // Off: the "All stations" graph (a station opens partway through the period,
  // so the totals jump) is shown.
  await expect(toggle).not.toBeChecked()
  await expect(dialog.getByText('All stations')).toBeVisible()
  await expect(dialog.getByText('Established only')).toBeHidden()
  await expect(dialog.getByText(/totals jump/)).toBeVisible()

  // Enabling switches to the "Established only" graph.
  await toggle.click()
  await expect(toggle).toBeChecked()
  await expect(dialog.getByText('Established only')).toBeVisible()
  await expect(dialog.getByText('All stations')).toBeHidden()
  await expect(dialog.getByText(/totals grow more evenly/)).toBeVisible()

  // Disabling switches back to "All stations".
  await toggle.click()
  await expect(toggle).not.toBeChecked()
  await expect(dialog.getByText('All stations')).toBeVisible()
  await expect(dialog.getByText('Established only')).toBeHidden()
})

test('the individual option shows two date pickers and disables compare', async ({ page }) => {
  await openDetailPage(page)
  const dialog = await openSettings(page)

  const compare = dialog.getByRole('checkbox', { name: 'Compare previous period' })
  await expect(compare).toBeEnabled()

  await dialog.getByRole('button', { name: 'Individual', exact: true }).click()
  // `exact: true` disambiguates from the "Exclude new stations from trends"
  // switch, which also contains the substring "From".
  await expect(dialog.getByLabel('From', { exact: true })).toBeVisible()
  await expect(dialog.getByLabel('To', { exact: true })).toBeVisible()
  await expect(compare).toBeDisabled()
  await expect(dialog.getByText(/not available for an individual date range/)).toBeVisible()
})

test('switching back from individual restores the prior compare value', async ({ page }) => {
  await openDetailPage(page)
  const dialog = await openSettings(page)
  const compare = dialog.getByRole('checkbox', { name: 'Compare previous period' })
  // The checkbox is controlled by the URL; `.click()` + an explicit wait is
  // more robust than `.check()` against the URL round-trip re-render.
  await compare.click()
  await expect(compare).toBeChecked()

  // Individual keeps the value but disables the box.
  await dialog.getByRole('button', { name: 'Individual', exact: true }).click()
  await expect(compare).toBeDisabled()
  await expect(compare).toBeChecked()

  // Back to a fixed interval: the box is enabled again with the SAME value.
  await dialog.getByRole('button', { name: 'This week', exact: true }).click()
  await expect(compare).toBeEnabled()
  await expect(compare).toBeChecked()
})

test('the individual range is drafted in the dialog and stored in the URL on Apply', async ({
  page,
}) => {
  await openDetailPage(page)
  const dialog = await openSettings(page)
  await dialog.getByRole('button', { name: 'Individual', exact: true }).click()

  // Editing the draft must not touch the URL or fetch the range.
  await dialog.getByLabel('From', { exact: true }).fill('2024-01-01')
  await dialog.getByLabel('To', { exact: true }).fill('2024-03-31')
  await expect(page).not.toHaveURL(/timeframe=individual/)
  await expect(page).not.toHaveURL(/[?&]from=/)

  const rangeRequest = page.waitForRequest(
    (request) =>
      request.url().includes('/api/bff/station-detail/') &&
      request.url().includes('/graphs/day') &&
      request.url().includes('from=') &&
      request.url().includes('to='),
  )
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(rangeRequest).resolves.toBeTruthy()

  // Apply is the only write: the display dates land in the URL so a shared link
  // restores the same view.
  await expect(page).toHaveURL(/[?&]timeframe=individual/)
  await expect(page).toHaveURL(/[?&]from=2024-01-01/)
  await expect(page).toHaveURL(/[?&]to=2024-03-31/)
})

test('the settings are restored from the cookie on a bare URL and re-shared', async ({ page }) => {
  const stationId = await openDetailPage(page)
  const dialog = await openSettings(page)
  await dialog.getByRole('button', { name: 'This year', exact: true }).click()
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(page).toHaveURL(/[?&]timeframe=year/)

  // A bare URL (no timeframe param) restores the cookie and writes it back into
  // the URL so the view is shareable again.
  await page.goto(`/stations/${stationId}`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()
  await expect(page).toHaveURL(/[?&]timeframe=year/)
})

test('the exclude-new-stations setting applies to real station data on the detail page', async ({
  page,
}) => {
  await openDetailPage(page)

  // With the setting off, every overview metric reports a trend — no "New"
  // indicator anywhere.
  await expect(page.getByTitle('Opened during the compared period')).toBeHidden()

  const dialog = await openSettings(page)
  const toggle = dialog.getByRole('switch', { name: SETTING_LABEL })
  await toggle.click()
  await expect(toggle).toBeChecked()
  await dialog.getByRole('button', { name: 'Apply' }).click()

  // The seeded station only has ~45 days of history, so with the setting on the
  // month and year metrics have no like-for-like baseline and are flagged "New"
  // (the day/week metrics keep their trends because the station already existed
  // in their comparison windows).
  await expect(page.getByTitle('Opened during the compared period').first()).toBeVisible()
})

test('the individual range renders real buckets without a previous-period overlay', async ({
  page,
}) => {
  await openDetailPage(page)
  const statsSection = page.locator('section').filter({
    has: page.getByRole('heading', { name: 'Detailed statistics' }),
  })

  // A one-week range fully inside the seeded rolling data (Münster spans the
  // last 45 days), computed relative to today so the chart always draws real
  // buckets. Exactly seven days maps to the week resolution set (default mid =
  // 1-hour buckets). Capture the request to prove the individual range is
  // fetched without a compare (previous period) parameter.
  const from = daysAgo(7)
  const to = daysAgo(1)
  const dialog = await openSettings(page)
  await dialog.getByRole('button', { name: 'Individual', exact: true }).click()
  await dialog.getByLabel('From', { exact: true }).fill(from)
  await dialog.getByLabel('To', { exact: true }).fill(to)
  // Draft only: no URL write, no fetch before Apply.
  await expect(page).not.toHaveURL(/timeframe=individual/)

  const individualRequest = page.waitForRequest(
    (request) =>
      request.url().includes('/api/bff/station-detail/') &&
      request.url().includes('/graphs/day') &&
      request.url().includes('from=') &&
      request.url().includes('to=') &&
      !request.url().includes('compare'),
  )
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(individualRequest).resolves.toBeTruthy()

  // The chart card switches to the individual range and renders the bucket
  // series (not just the URL round-trip). A 7-day range uses the week set, whose
  // finest available slot is 30-minute buckets.
  await expect(statsSection.getByText('Individual range', { exact: true })).toBeVisible()
  await expect(statsSection.getByText('30-minute buckets', { exact: true })).toBeVisible()
  await expect(statsSection.locator('.recharts-wrapper').first()).toBeVisible()
})

test('the resolution buttons reflect the timeframe and drive the graph request on Apply', async ({
  page,
}) => {
  await openDetailPage(page)
  const dialog = await openSettings(page)

  // The default timeframe is "This week", so its resolution set is shown. With
  // no persisted level the dialog derives the finest available slot (30 Min on
  // a quarter-hour source).
  const halfHour = dialog.getByRole('button', { name: '30 Min', exact: true })
  await expect(halfHour).toBeVisible()
  await expect(halfHour).toHaveAttribute('aria-pressed', 'true')
  await expect(dialog.getByRole('button', { name: 'Hour', exact: true })).toBeVisible()
  const day = dialog.getByRole('button', { name: 'Day', exact: true })
  await expect(day).toBeVisible()

  // Picking the coarsest (low) level only edits the draft: no URL write, no
  // request yet.
  await day.click()
  await expect(day).toHaveAttribute('aria-pressed', 'true')
  await expect(page).not.toHaveURL(/[?&]resolution=/)

  // Apply writes `resolution=low` and issues the week request with `day`.
  const lowRequest = page.waitForRequest(
    (request) =>
      request.url().includes('/api/bff/station-detail/') &&
      request.url().includes('/graphs/week') &&
      request.url().includes('resolution=day'),
  )
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(lowRequest).resolves.toBeTruthy()
  await expect(page).toHaveURL(/[?&]resolution=low/)
})

test('the resolution level is stored in the URL and restored on a bare URL', async ({ page }) => {
  const stationId = await openDetailPage(page)
  const dialog = await openSettings(page)

  // Coarsest on the week set (Day) -> `resolution=low` on Apply only.
  const day = dialog.getByRole('button', { name: 'Day', exact: true })
  await day.click()
  await expect(page).not.toHaveURL(/[?&]resolution=/)
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(page).toHaveURL(/[?&]resolution=low/)

  // A bare URL (no settings params) restores the level from the cookie and
  // writes it back into the URL, so a shared link keeps the resolution.
  await page.goto(`/stations/${stationId}`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()
  await expect(page).toHaveURL(/[?&]resolution=low/)

  const restoredDialog = await openSettings(page)
  await expect(restoredDialog.getByRole('button', { name: 'Day', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  )
})

test('an individual range beyond one year drops the day resolution', async ({ page }) => {
  await openDetailPage(page)
  const dialog = await openSettings(page)
  await dialog.getByRole('button', { name: 'Individual', exact: true }).click()

  // A multi-year range uses the year set with the `Day` option dropped. The
  // dates are a draft: the URL must not change while the option set follows the
  // span.
  const fromInput = dialog.getByLabel('From', { exact: true })
  await fromInput.fill('2022-01-01')
  await expect(fromInput).toHaveValue('2022-01-01')
  const toInput = dialog.getByLabel('To', { exact: true })
  await toInput.fill('2024-12-31')
  await expect(toInput).toHaveValue('2024-12-31')
  await expect(page).not.toHaveURL(/[?&]from=/)

  await expect(dialog.getByRole('button', { name: 'Week', exact: true })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Month', exact: true })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Quarter', exact: true })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Day', exact: true })).toBeHidden()

  // Apply stores the range and the reconciled level.
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(page).toHaveURL(/[?&]from=2022-01-01/)
  await expect(page).toHaveURL(/[?&]to=2024-12-31/)
})

test('a period change is a draft: Cancel leaves the URL and the chart untouched', async ({
  page,
}) => {
  const stats = statsSection(page)
  const { dialog, graphsRequests } = await openPeriodDraft(page)

  // The draft must not reach the network or the URL.
  await expect.poll(() => graphsRequests.length).toBe(0)
  await expect(page).not.toHaveURL(/timeframe=/)

  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(dialog).toBeHidden()
  // The applied view is still the week one; no request was issued.
  await expect(page.getByText('This week', { exact: true })).toBeVisible()
  await expect(stats.getByText('30-minute buckets', { exact: true })).toBeVisible()
  await expect.poll(() => graphsRequests.length).toBe(0)
})

test('Apply issues exactly one graphs request for the reconciled period', async ({ page }) => {
  const { dialog, graphsRequests } = await openPeriodDraft(page)
  // The 30-day set on a quarter-hour source keeps the finest slot (Hour).
  await expect(dialog.getByRole('button', { name: 'Hour', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  )
  // Still draft-only: nothing was fetched before Apply.
  await expect.poll(() => graphsRequests.length).toBe(0)
  await dialog.getByRole('button', { name: 'Apply' }).click()

  await expect.poll(() => graphsRequests.length).toBe(1)
  expect(graphsRequests[0]).toContain('/graphs/last_30_days')
  expect(graphsRequests[0]).toContain('resolution=hour')
  await expect(page).toHaveURL(/[?&]timeframe=last_30_days/)
  await expect(page).toHaveURL(/[?&]resolution=high/)
})

/// The aggregate "Detailed statistics" section on the station-detail page (it
/// holds the settings-driven bar chart; its weekday/hour companions are polar
/// radars, so any cartesian x-axis inside it belongs to the main chart).
function statsSection(page: Page) {
  return page.locator('section').filter({
    has: page.getByRole('heading', { name: 'Detailed statistics' }),
  })
}

/// The recharts x-axis tick labels of the main chart.
function xAxisLabels(page: Page) {
  return statsSection(page).locator(
    '.recharts-xAxis-tick-labels .recharts-cartesian-axis-tick-value',
  )
}

test('the Last-30-days hourly x-axis shows unique dated labels, not repeated 00:00', async ({
  page,
}) => {
  await openDetailPage(page)
  const dialog = await openSettings(page)

  // 30 days + the high (Hour) resolution of the 30-day set = ~720 hourly
  // buckets. The regression labelled every visible tick with the bare
  // time-of-day, so they all collapsed to "00:00"; the fix dates each label
  // (`dd.MM., HH:mm`). Apply (closing the dialog) between settings changes, as
  // the timeframe assertion only settles once the dialogue is closed.
  await dialog.getByRole('button', { name: 'Last 30 days', exact: true }).click()
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(page).toHaveURL(/[?&]timeframe=last_30_days/)
  await expect(statsSection(page).getByText('1-day buckets', { exact: true })).toBeVisible()

  const highDialog = await openSettings(page)
  await highDialog.getByRole('button', { name: 'Hour', exact: true }).click()
  await highDialog.getByRole('button', { name: 'Apply' }).click()
  await expect(page).toHaveURL(/[?&]resolution=high/)
  await expect(statsSection(page).getByText('1-hour buckets', { exact: true })).toBeVisible()

  const labels = (await xAxisLabels(page).allTextContents())
    .map((label) => label.trim())
    .filter(Boolean)
  expect(labels.length).toBeGreaterThan(3)
  expect(labels.every((label) => label !== '00:00')).toBe(true)
  expect(new Set(labels).size).toBeGreaterThan(1)
  expect(labels.every((label) => /^\d{2}\.\d{2}\., \d{2}:\d{2}$/.test(label))).toBe(true)
})

test('the This-year weekly x-axis shows each month once, no JanJanFebFeb', async ({ page }) => {
  await openDetailPage(page)
  const dialog = await openSettings(page)

  // "This year" defaults to the mid resolution = 1-week buckets; the regression
  // repeated the bare month name across several week buckets in each month.
  await dialog.getByRole('button', { name: 'This year', exact: true }).click()
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(statsSection(page).getByText('1-week buckets', { exact: true })).toBeVisible()

  const labels = (await xAxisLabels(page).allTextContents())
    .map((label) => label.trim())
    .filter(Boolean)
  expect(labels.length).toBeGreaterThan(0)
  for (let i = 1; i < labels.length; i += 1) {
    expect(labels[i]).not.toBe(labels[i - 1])
  }
})
