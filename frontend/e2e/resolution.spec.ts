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

/// A tick of the week chart with day buckets: a bare weekday (`Mo`, `Mo.` in
/// de-DE). The hourly form (`Mo 00:00`) and a calendar date (`30.11.`) both fail
/// this — that is the regression #70 fixed, so the assertion pins the form.
const isWeekdayTick = (label: string) => /^[A-Za-zÄÖÜäöüß]{2,3}\.?$/.test(label)
/// A tick for day buckets outside the week view: `dd.MM.` and nothing else. The
/// hourly form would render `dd.MM. HH:mm` and fail.
const isDateTick = (label: string) => /^\d{1,2}\.\d{2}\.?$/.test(label)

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
  await expect(
    statsSection(page).getByText('1-day buckets · source provides daily values'),
  ).toBeVisible()

  // Week view with day buckets draws one aligned weekday per day. "This week" is
  // the current calendar week and the seeded series ends today, so only today is
  // populated: exactly one tick is the correct rendering, and what must hold is
  // its form — a bare weekday, never `Mo 00:00`.
  await expect
    .poll(async () => (await xAxisLabels(page).allTextContents()).filter((l) => l.trim()).length)
    .toBeGreaterThan(0)
  const weekLabels = (await xAxisLabels(page).allTextContents())
    .map((label) => label.trim())
    .filter(Boolean)
  expect(weekLabels.filter((label) => !isWeekdayTick(label))).toEqual([])

  // The 30-day window holds the whole seeded month of daily values, so the axis
  // has many ticks: this is where a full axis of date labels is observable.
  await page.goto(`/stations/${stationId}?timeframe=last_30_days`, {
    waitUntil: 'domcontentloaded',
  })
  await expect(page.getByRole('link', { name: 'Back to map' })).toBeVisible()
  // The 30-day view's default level is already `Day`, so it is not clamped and
  // carries no source hint — the plain bucket label is the right expectation.
  await expect(statsSection(page).getByText('1-day buckets', { exact: true })).toBeVisible()
  await expect
    .poll(async () => (await xAxisLabels(page).allTextContents()).filter((l) => l.trim()).length)
    .toBeGreaterThan(1)
  const monthLabels = (await xAxisLabels(page).allTextContents())
    .map((label) => label.trim())
    .filter(Boolean)
  expect(monthLabels.filter((label) => !isDateTick(label))).toEqual([])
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

  await expect(
    statsSection(page).getByText('1-day buckets · source provides daily values'),
  ).toBeVisible()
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
