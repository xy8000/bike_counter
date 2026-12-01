import { expect, test, type Page } from '@playwright/test'

/// The data-sources pages: the overview lists one section per configured data
/// source (seeded all seven: Münster, Bonn, Hamburg, Eco-Counter, Hessen Mobil,
/// Düsseldorf and Köln) with its counts, and clicking one opens the detail page
/// (image + map + Data-Overview + badges) including the paginated import jobs.
test.beforeEach(async ({ page }) => {
  await page.goto('/data-sources')
  await expect(page.getByRole('heading', { name: /Data sources/ })).toBeVisible()
})

test('overview shows one section per data source with counts', async ({ page }) => {
  const cards = page.locator('a[href^="/data-sources/"]')
  await expect(cards).toHaveCount(7)

  await expect(cards.filter({ hasText: 'Münster' })).toBeVisible()
  await expect(cards.filter({ hasText: 'Bonn' })).toBeVisible()
  await expect(cards.filter({ hasText: 'Hamburg' })).toBeVisible()
  await expect(cards.filter({ hasText: 'Eco-Counter' })).toBeVisible()
  await expect(cards.filter({ hasText: 'Hessen Mobil' })).toBeVisible()
  await expect(cards.filter({ hasText: 'Düsseldorf' })).toBeVisible()
  await expect(cards.filter({ hasText: 'Stadt Köln' })).toBeVisible()

  // Every section shows a small image (the SVG fallback until a provider
  // serves a logo) and the "Last successful import" label.
  await expect(page.getByText('Last successful import', { exact: false }).first()).toBeVisible()
  await expect(page.locator('a[href^="/data-sources/"] img').first()).toBeVisible()
})

test('clicking a data source opens the detail page', async ({ page }) => {
  await page.getByRole('link', { name: /Münster/ }).click()

  await expect(page).toHaveURL(/\/data-sources\/[0-9a-f-]+/)
  await expect(page.getByRole('heading', { name: /Münster/ })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Data overview' })).toBeVisible()

  // The detail shows the (large) image, the map of provided stations and the
  // station/channel facts.
  await expect(page.getByAltText('Münster', { exact: true })).toBeVisible()
  await expect(page.getByText('Stations', { exact: true })).toBeVisible()
  await expect(page.getByText('Channels', { exact: true })).toBeVisible()
  await expect(page.getByText('First data from', { exact: true })).toBeVisible()
  await expect(page.getByText('Data imported until', { exact: true })).toBeVisible()
})

/// Opens Münster's detail page and returns its path, so the pagination tests can
/// build shareable deep links without hard-coding a seeded UUID.
async function openMuenster(page: Page): Promise<string> {
  await page.getByRole('link', { name: /Münster/ }).click()
  await expect(page).toHaveURL(/\/data-sources\/[0-9a-f-]+/)
  await expect(page.getByRole('heading', { name: 'Import jobs' })).toBeVisible()
  return new URL(page.url()).pathname
}

test('the Import jobs table shows 10 runs per page by default', async ({ page }) => {
  // Register before the click so the initial page request is not missed.
  const firstPageResponse = page.waitForResponse(
    (response) =>
      response.url().includes('/imports?offset=0&limit=10') && response.status() === 200,
  )

  await openMuenster(page)

  // Issue #62: the table starts with the newest 10 of the 55 seeded runs.
  const rows = page.getByTestId('import-run-row')
  await expect(rows).toHaveCount(10)
  await expect(page.getByText('Showing 1-10 of 55 import jobs')).toBeVisible()
  await expect(page.getByText('Page 1 of 6')).toBeVisible()

  // The old "Successful" column is replaced by the canonical status.
  await expect(page.getByRole('columnheader', { name: 'Status' })).toBeVisible()
  await expect(page.getByRole('columnheader', { name: 'Successful' })).toHaveCount(0)
  await expect(rows.first().getByText('FINISHED')).toBeVisible()

  const payload = await (await firstPageResponse).json()
  expect(payload.total).toBe(55)
  expect(payload.items).toHaveLength(10)
  expect(payload.offset).toBe(0)
  expect(payload.limit).toBe(10)
  expect(payload.average_duration_seconds).toBe(30)
  expect(payload.items[0].status).toBe('FINISHED')
  expect(payload.items[0]).not.toHaveProperty('successful')

  // Nothing to share until the user pages: the default window stays out of the URL.
  expect(new URL(page.url()).search).toBe('')
})

test('paging keeps the page in the URL and back/forward walk the pages', async ({ page }) => {
  await openMuenster(page)
  const rows = page.getByTestId('import-run-row')
  const previous = page.getByRole('button', { name: 'Previous' })
  const next = page.getByRole('button', { name: 'Next' })

  await expect(previous).toBeDisabled()

  await next.click()
  await expect(page).toHaveURL(/[?&]page=2/)
  await expect(page.getByText('Showing 11-20 of 55 import jobs')).toBeVisible()
  await expect(page.getByText('Page 2 of 6')).toBeVisible()
  await expect(rows).toHaveCount(10)
  await expect(previous).toBeEnabled()

  await page.goBack()
  await expect(page.getByText('Showing 1-10 of 55 import jobs')).toBeVisible()
  await expect(page.getByText('Page 1 of 6')).toBeVisible()
})

test('choosing a page size writes it to the URL and refetches from the first page', async ({
  page,
}) => {
  const dataSourcePath = await openMuenster(page)

  // Start on page 2 so the size change has a page to reset.
  await page.getByRole('button', { name: 'Next' }).click()
  await expect(page.getByText('Page 2 of 6')).toBeVisible()

  await page.getByLabel('Rows per page').selectOption('25')

  const url = new URL(page.url())
  expect(url.pathname).toBe(dataSourcePath)
  expect(url.searchParams.get('page_size')).toBe('25')
  expect(url.searchParams.get('page')).toBeNull()

  await expect(page.getByTestId('import-run-row')).toHaveCount(25)
  await expect(page.getByText('Showing 1-25 of 55 import jobs')).toBeVisible()
  await expect(page.getByText('Page 1 of 3')).toBeVisible()
})

test('a shared URL restores the page size and the page', async ({ page }) => {
  const dataSourcePath = await openMuenster(page)

  await page.goto(`${dataSourcePath}?page_size=25&page=2`)

  await expect(page.getByTestId('import-run-row')).toHaveCount(25)
  await expect(page.getByText('Showing 26-50 of 55 import jobs')).toBeVisible()
  await expect(page.getByText('Page 2 of 3')).toBeVisible()
  await expect(page.getByLabel('Rows per page')).toHaveValue('25')
})

test('the last page shows the remaining rows and disables Next', async ({ page }) => {
  const dataSourcePath = await openMuenster(page)

  await page.goto(`${dataSourcePath}?page_size=10&page=6`)

  await expect(page.getByTestId('import-run-row')).toHaveCount(5)
  await expect(page.getByText('Showing 51-55 of 55 import jobs')).toBeVisible()
  await expect(page.getByText('Page 6 of 6')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Next' })).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Previous' })).toBeEnabled()
})

test('a page size outside the presets is honoured and shown in the select', async ({ page }) => {
  const dataSourcePath = await openMuenster(page)

  await page.goto(`${dataSourcePath}?page_size=7`)

  await expect(page.getByTestId('import-run-row')).toHaveCount(7)
  await expect(page.getByText('Showing 1-7 of 55 import jobs')).toBeVisible()
  await expect(page.getByLabel('Rows per page')).toHaveValue('7')
})

test('a non-numeric page size falls back to the default', async ({ page }) => {
  const dataSourcePath = await openMuenster(page)

  await page.goto(`${dataSourcePath}?page_size=abc`)

  await expect(page.getByTestId('import-run-row')).toHaveCount(10)
  await expect(page.getByText('Page 1 of 6')).toBeVisible()
  await expect(page.getByLabel('Rows per page')).toHaveValue('10')
})

test('a page size above the API bound is clamped to 500', async ({ page }) => {
  const dataSourcePath = await openMuenster(page)

  await page.goto(`${dataSourcePath}?page_size=9999`)

  // 500 is larger than the 55 seeded runs, so everything fits on one page.
  await expect(page.getByTestId('import-run-row')).toHaveCount(55)
  await expect(page.getByText('Showing 1-55 of 55 import jobs')).toBeVisible()
  await expect(page.getByText('Page 1 of 1')).toBeVisible()
})

test('a URL pointing past the last page falls back to the last page', async ({ page }) => {
  const dataSourcePath = await openMuenster(page)

  await page.goto(`${dataSourcePath}?page_size=10&page=99`)

  await expect(page.getByText('Showing 51-55 of 55 import jobs')).toBeVisible()
  await expect(page).toHaveURL(/[?&]page=6/)
  await expect(page.getByText('Page 6 of 6')).toBeVisible()
})

test('the page size is not persisted outside the URL', async ({ page }) => {
  await openMuenster(page)

  await page.getByLabel('Rows per page').selectOption('50')
  await expect(page.getByText('Page 1 of 2')).toBeVisible()

  const stored = await page.evaluate(() => ({
    local: Object.keys(localStorage).filter((key) => key.includes('page')),
    session: Object.keys(sessionStorage),
    cookie: document.cookie,
  }))
  expect(stored.local).toEqual([])
  expect(stored.session).toEqual([])
  expect(stored.cookie).toBe('')
})

test('top-bar link reaches the data-sources overview from the map', async ({ page }) => {
  await page.goto('/')
  await page.getByRole('link', { name: /Data sources/ }).click()
  await expect(page).toHaveURL(/\/data-sources$/)
  await expect(page.getByRole('heading', { name: /Data sources/ })).toBeVisible()
})

/// Issue #67: the map and the import table must not wait for the aggregate
/// payload. The aggregate request is held open until the map and the table have
/// been asserted, so the staging is proven instead of merely being fast.
test('the map and the import table render before the aggregate payload resolves', async ({
  page,
}) => {
  let releaseDetail!: () => void
  const detailHeld = new Promise<void>((resolve) => {
    releaseDetail = resolve
  })
  // Matches only `GET /api/bff/data-sources/{id}` — not `/stations`, `/status`
  // or the `/imports` page.
  await page.route(/\/api\/bff\/data-sources\/[0-9a-f-]+$/, async (route) => {
    await detailHeld
    await route.continue()
  })

  await page.getByRole('link', { name: /Münster/ }).click()
  await expect(page).toHaveURL(/\/data-sources\/[0-9a-f-]+/)

  // The map markers come from their own endpoint and are already painted.
  const map = page.getByLabel('Münster stations map')
  await expect(map).toBeVisible()
  await expect(map.locator('img').first()).toBeVisible()

  // The import table has its own request, which started in parallel.
  await expect(page.getByTestId('import-run-row').first()).toBeVisible()

  // The aggregate payload is still pending: no Data-Overview yet.
  await expect(page.getByRole('heading', { name: 'Data overview' })).toHaveCount(0)

  releaseDetail()

  // Once it resolves the stats appear — the map and the table stay put.
  await expect(page.getByRole('heading', { name: 'Data overview' })).toBeVisible()
  await expect(page.getByText('Numbers as of', { exact: false })).toBeVisible()
  await expect(map).toBeVisible()
  await expect(page.getByTestId('import-run-row').first()).toBeVisible()
})
