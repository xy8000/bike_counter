import { expect, test } from '@playwright/test'
import { formatBytes } from '../src/lib/format'

/// The storage endpoint behind the header info dialog.
const STORAGE_URL = '**/api/bff/storage'

/// A size rendered by the dialog: a number plus one of the binary units.
const SIZE_PATTERN = /^\d+(\.\d+)?\s?(B|kB|MB|GB|TB|PB)$/

/// The header info popup shows how much space the data occupies: the database
/// total, the biggest tables with their share (measurements dominating) and the
/// row/dead/autovacuum context. The assertions cross-check against the API
/// response instead of pinning literals.
test('the header info dialog shows the database storage footprint', async ({ page }) => {
  const storageRequests: string[] = []
  page.on('request', (request) => {
    if (request.url().includes('/api/bff/storage')) storageRequests.push(request.url())
  })

  await page.goto('/', { waitUntil: 'domcontentloaded' })
  const trigger = page.getByRole('button', { name: /^updated / })
  await expect(trigger).toBeVisible()

  // Nothing about storage is fetched before the dialog is opened.
  expect(storageRequests).toHaveLength(0)

  await trigger.click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByRole('heading', { name: 'Global summary' })).toBeVisible()
  await expect(dialog.getByRole('heading', { name: 'Storage' })).toBeVisible()

  const total = dialog.locator('[data-testid="storage-total"]')
  await expect(total).toHaveText(SIZE_PATTERN)
  expect(await total.textContent()).not.toBe('0 B')
  expect(storageRequests.length).toBeGreaterThan(0)

  // Cross-check: the rendered total is the formatted database size of the API.
  const response = await page.request.get('/api/bff/storage')
  expect(response.ok()).toBe(true)
  const storage = (await response.json()) as {
    database_size_bytes: number
    tables: { name: string; total_bytes: number }[]
  }
  await expect(total).toHaveText(formatBytes(storage.database_size_bytes))
  const measurementsTable = storage.tables.find((table) => table.name === 'measurements')
  expect(measurementsTable).toBeDefined()
  expect(measurementsTable?.total_bytes).toBeGreaterThan(0)

  // `measurements` is listed with a real size, not an empty row.
  const rows = dialog.locator('[data-testid="storage-table"]')
  const measurements = rows.filter({ hasText: 'measurements' }).first()
  await expect(measurements).toBeVisible()
  expect((await measurements.textContent()) ?? '').not.toMatch(/\b0 B\b/)

  // The shares are percentages of the table total and add up to ~100 % (this
  // relies on the seeded database: `measurements` plus the rolled-up tables).
  const shares = await dialog.locator('[data-testid="storage-share"]').allTextContents()
  expect(shares.length).toBeGreaterThan(1)
  const percents = shares.map((share) => Number.parseFloat(share))
  expect(percents.every((percent) => Number.isFinite(percent) && percent >= 0)).toBe(true)
  const sum = percents.reduce((accumulated, percent) => accumulated + percent, 0)
  expect(sum).toBeGreaterThan(99)
  expect(sum).toBeLessThan(101)

  // The footnote explains why a size can stay high after a delete.
  await expect(dialog.getByText(/Space freed by deleted data is reclaimed later/)).toBeVisible()
})

test('the info dialog fits a 320 px phone without clipping its content', async ({ page }) => {
  // Regression: the dialog is a CSS grid with `p-6`; a child that cannot shrink
  // (a `truncate` label, a fixed-width number column) pushes the grid column past
  // the padding box, and `overflow-y-auto` then clips the right-hand column
  // instead of scrolling. Comparing scrollWidth with clientWidth is the only
  // check that catches it — the bounding box of the dialog stays correct.
  await page.setViewportSize({ width: 320, height: 760 })
  await page.goto('/', { waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: /^updated / }).click()

  const dialog = page.getByRole('dialog')
  await expect(dialog.getByTestId('storage-total')).toBeVisible()
  await expect(dialog.getByTestId('storage-table').first()).toBeVisible()

  const overflow = await dialog.evaluate((element) => ({
    scroll: element.scrollWidth,
    client: element.clientWidth,
  }))
  expect(overflow.scroll).toBeLessThanOrEqual(overflow.client)

  // No label inside a row may be cut off at this width either.
  const clippedLabels = await dialog.evaluate(
    (element) =>
      [
        ...element.querySelectorAll('[data-testid="storage-table"] > div > span:first-child'),
      ].filter((label) => label.scrollWidth > label.clientWidth + 1).length,
  )
  expect(clippedLabels).toBe(0)
})

test('the storage block reports unavailable without breaking the info dialog', async ({ page }) => {
  // Simulate a deployment whose database role may not read the catalogs.
  await page.route(STORAGE_URL, (route) => route.fulfill({ status: 500, body: 'unavailable' }))

  await page.goto('/', { waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: /^updated / }).click()

  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('Unavailable', { exact: true })).toBeVisible()
  // The counting summary is unaffected and the dialog stays closable.
  await expect(dialog.getByText('Bikes / last day', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
})
