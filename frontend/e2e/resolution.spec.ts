import { expect, test, type Page } from '@playwright/test'
import { CITY_BOUNDS } from './helpers'

/// The seeded Münster station whose only ingest is daily: `e2e-seed.sql` gives
/// "Neutor" one 86400 s value per day. Resolved through the API instead of
/// hardcoding a UUID so the fixture can be regenerated freely.
async function stationIdByName(page: Page, name: string): Promise<string> {
  const bounds = CITY_BOUNDS.Münster
  const query = new URLSearchParams({
    min_lat: String(bounds.min_lat),
    min_lng: String(bounds.min_lng),
    max_lat: String(bounds.max_lat),
    max_lng: String(bounds.max_lng),
  })
  const response = await page.request.get(`/api/bff/stations?${query.toString()}`)
  expect(response.ok()).toBe(true)
  const { items } = (await response.json()) as { items: { id: string; name: string }[] }
  const station = items.find((item) => item.name === name)
  expect(station, `seeded station "${name}" must be served by the API`).toBeTruthy()
  return (station as { id: string }).id
}

/// The aggregate "Detailed statistics" section (the settings-driven bar chart;
/// its polar companions own no cartesian x-axis).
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

/// The card must name the effective bucket *and* say why it was clamped.
async function expectClampedDayLabel(page: Page): Promise<void> {
  await expect(
    statsSection(page).getByText('1-day buckets · source provides daily values'),
  ).toBeVisible()
}

/// The 30-day view's default level is already `Day`, so nothing is clamped and
/// the card carries no source hint: the plain bucket label is the expectation.
async function expectPlainDayLabel(page: Page): Promise<void> {
  await expect(statsSection(page).getByText('1-day buckets', { exact: true })).toBeVisible()
}

/// The chart must draw x-axis ticks, and every one of them must have the shape
/// its resolution dictates — that shape, not the tick count, is the regression
/// #70 fixed (day buckets used to be labelled `Mo 00:00`). Polls, because
/// recharts renders the axis only once the series arrives.
async function expectAxisTickForms(
  page: Page,
  isExpected: (label: string) => boolean,
  minimum = 1,
): Promise<void> {
  await expect
    .poll(async () => (await xAxisLabels(page).allTextContents()).filter((l) => l.trim()).length)
    .toBeGreaterThanOrEqual(minimum)
  const labels = (await xAxisLabels(page).allTextContents())
    .map((label) => label.trim())
    .filter(Boolean)
  expect(labels.filter((label) => !isExpected(label))).toEqual([])
}

/// A tick of the week chart with day buckets: a bare weekday (`Mo`, `Mo.` in
/// de-DE). The hourly form (`Mo 00:00`) and a calendar date (`30.11.`) both fail
/// this — that is the regression #70 fixed, so the assertion pins the form.
const isWeekdayTick = (label: string) => /^[A-Za-zÄÖÜäöüß]{2,3}\.?$/.test(label)
/// A tick for day buckets outside the week view: `dd.MM.` and nothing else. The
/// hourly form would render `dd.MM. HH:mm` and fail.
const isDateTick = (label: string) => /^\d{1,2}\.\d{2}\.?$/.test(label)

function bboxQuery(bounds: {
  min_lat: number
  min_lng: number
  max_lat: number
  max_lng: number
}): URLSearchParams {
  return new URLSearchParams({
    min_lat: String(bounds.min_lat),
    min_lng: String(bounds.min_lng),
    max_lat: String(bounds.max_lat),
    max_lng: String(bounds.max_lng),
  })
}

/// The seeded stations inside Münster, resolved through the API so the fixture
/// can be regenerated freely (no hardcoded UUIDs or coordinates).

async function muensterStations(
  page: Page,
): Promise<{ id: string; name: string; latitude: number; longitude: number }[]> {
  const response = await page.request.get(
    `/api/bff/stations?${bboxQuery(CITY_BOUNDS.Münster).toString()}`,
  )
  expect(response.ok()).toBe(true)
  const { items } = (await response.json()) as {
    items: { id: string; name: string; latitude: number; longitude: number }[]
  }
  return items
}

/// The seeded Münster station whose only ingest is daily: `e2e-seed.sql` gives
/// "Neutor" one 86400 s value per day. Resolved through the API instead of
/// hardcoding a UUID so the fixture can be regenerated freely.

async function boundsAround(page: Page, names: string[]): Promise<URLSearchParams> {
  const items = await muensterStations(page)
  const chosen = names.map((name) => {
    const station = items.find((item) => item.name === name)
    expect(station, `seeded station "${name}" must be positioned`).toBeTruthy()
    return station as { latitude: number; longitude: number }
  })
  const latitudes = chosen.map((station) => station.latitude)
  const longitudes = chosen.map((station) => station.longitude)
  const span = 0.001
  return bboxQuery({
    min_lat: Math.min(...latitudes) - span,
    min_lng: Math.min(...longitudes) - span,
    max_lat: Math.max(...latitudes) + span,
    max_lng: Math.max(...longitudes) + span,
  })
}

/// The aggregate "Detailed statistics" section (the settings-driven bar chart;
/// its polar companions own no cartesian x-axis).

async function summaryApiResolution(page: Page, query: URLSearchParams): Promise<string | null> {
  const response = await page.request.get(
    `/api/bff/stations/summary/graphs/week?${query.toString()}&resolution=hour`,
  )
  expect(response.ok()).toBe(true)
  const body = (await response.json()) as { resolution: string | null }
  return body.resolution
}

/// The effective bucket resolution the graphs API reports for a timeframe.
async function apiResolution(
  page: Page,
  stationId: string,
  timeframe: string,
  resolution: string,
): Promise<string | null> {
  const response = await page.request.get(
    `/api/bff/station-detail/${stationId}/graphs/${timeframe}?resolution=${resolution}`,
  )
  expect(response.ok()).toBe(true)
  const body = (await response.json()) as { resolution: string | null }
  return body.resolution
}

test('a daily-only station labels "This week" as 1-day buckets with weekday labels', async ({
  page,
}) => {
  const stationId = await stationIdByName(page, 'Neutor')

  // The API reports the effective (clamped) width, not the requested hourly one.
  expect(await apiResolution(page, stationId, 'week', 'hour')).toBe('day')

  await page.goto(`/stations/${stationId}?timeframe=week`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()

  // The chart label follows the response: the day bucket plus the source hint.
  await expectClampedDayLabel(page)

  // Week view: one aligned weekday per day, never the hourly `Mo 00:00`.
  await expectAxisTickForms(page, isWeekdayTick)

  // The 30-day window holds the whole seeded month of daily values, so the axis
  // has many ticks: this is where a full axis of date labels is observable.
  await page.goto(`/stations/${stationId}?timeframe=last_30_days`, {
    waitUntil: 'domcontentloaded',
  })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()
  await expectPlainDayLabel(page)
  await expectAxisTickForms(page, isDateTick, 2)
})

test('an hourly station still labels "This week" as 1-hour buckets', async ({ page }) => {
  // Münster's other stations ingest at 900 s, so the hourly week default is
  // supported: the API must not clamp and the chart must keep its hour label.
  const stationId = await stationIdByName(page, 'Bismarckallee')
  expect(await apiResolution(page, stationId, 'week', 'hour')).toBe('hour')

  await page.goto(`/stations/${stationId}?timeframe=week`, { waitUntil: 'domcontentloaded' })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()

  await expect(statsSection(page).getByText('1-hour buckets', { exact: true })).toBeVisible()
  await expect(statsSection(page).getByText(/source provides/)).toHaveCount(0)
})

test('a shared resolution=high link on the daily station shows the clamped label and hint', async ({
  page,
}) => {
  const stationId = await stationIdByName(page, 'Neutor')

  // An old/bookmarked link requests the finest level; it must keep working
  // (never 400) and be served at the native width.
  await page.goto(`/stations/${stationId}?timeframe=week&resolution=high`, {
    waitUntil: 'domcontentloaded',
  })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()
  await expect(page).toHaveURL(/[?&]resolution=high/)

  await expectClampedDayLabel(page)
  await expect(statsSection(page).getByText('1-hour buckets', { exact: true })).toHaveCount(0)

  // The settings dialog keeps the finer levels visible but disabled, and says
  // why (the URL/cookie persistence of the level itself is unchanged).
  await page.getByRole('button', { name: 'Calculation settings' }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByRole('heading', { name: 'Bike-Trends settings' })).toBeVisible()
  await expect(dialog.getByRole('button', { name: '30 Min', exact: true })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Hour', exact: true })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Day', exact: true })).toBeEnabled()
  await expect(
    dialog.getByText('This source provides daily values, so finer resolutions are unavailable.'),
  ).toBeVisible()
})

test('the summary dialog disables the resolutions a mixed selection cannot honour', async ({
  page,
}) => {
  // Münster's Neutor is daily-only while Bismarckallee ingests at 900 s, so a
  // selection containing both can only honour day buckets — the summary shell
  // reports that coarsest width and the dialog must disable the finer levels.
  const query = await boundsAround(page, ['Neutor', 'Bismarckallee'])
  expect(await summaryApiResolution(page, query)).toBe('day')

  await page.goto(`/summary?${query.toString()}&timeframe=week`, {
    waitUntil: 'domcontentloaded',
  })
  await expect(page.getByRole('heading', { name: 'Station summary' })).toBeVisible({
    timeout: 240_000,
  })

  // The chart label follows the response, not the requested (hourly) level.
  await expectClampedDayLabel(page)

  // The summary must reach the same form as the detail page.
  await expectAxisTickForms(page, isWeekdayTick)

  // The same control as the detail page: the finer levels stay visible but
  // disabled, with the same hint (the persisted level itself is unchanged).
  await page.getByRole('button', { name: 'Calculation settings' }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByRole('heading', { name: 'Bike-Trends settings' })).toBeVisible()
  await expect(dialog.getByRole('button', { name: '30 Min', exact: true })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Hour', exact: true })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Day', exact: true })).toBeEnabled()
  await expect(
    dialog.getByText('This source provides daily values, so finer resolutions are unavailable.'),
  ).toBeVisible()

  // The 30-day window holds the whole seeded month, so the summary axis has many
  // ticks — all of them dates, none carrying a time of day.
  await page.goto(`/summary?${query.toString()}&timeframe=last_30_days`, {
    waitUntil: 'domcontentloaded',
  })
  await expect(page.getByRole('heading', { name: 'Station summary' })).toBeVisible({
    timeout: 240_000,
  })
  await expectPlainDayLabel(page)
  await expectAxisTickForms(page, isDateTick, 2)
})
