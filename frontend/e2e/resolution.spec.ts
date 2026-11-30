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

test('a daily-only station labels "This week" as 1-day buckets with date labels', async ({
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

  // The week axis now renders dates, never the misleading `Mo 00:00` hourly form.
  // Recharts draws the ticks when the series arrives, which can be a beat after
  // the card subtitle renders — poll for them instead of sampling in that tick.
  await expect
    .poll(async () => (await xAxisLabels(page).allTextContents()).filter((l) => l.trim()).length)
    .toBeGreaterThan(1)
  const labels = (await xAxisLabels(page).allTextContents())
    .map((label) => label.trim())
    .filter(Boolean)
  expect(labels.every((label) => !label.includes(':'))).toBe(true)
  expect(labels).not.toContain('00:00')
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
