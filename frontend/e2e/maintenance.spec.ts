import { expect, test, type Route } from '@playwright/test'

/// A migration window as the gate reports it: every data route answers the
/// maintenance 503, only `/api/v1/maintenance` is served. The spec intercepts
/// both `/api/v1/**` (the maintenance endpoint and the public API) and
/// `/api/bff/**` (the SPA's payload routes), so it runs without a backend and
/// fails on a build that has no maintenance page.

const MAINTENANCE_BODY = { maintenance: true, retryAfterSeconds: 5 }

test('a migration window shows the running step, updates its age and returns to the requested route', async ({
  page,
}) => {
  let active = true
  let maintenancePolls = 0

  const gate = async (route: Route) => {
    const path = new URL(route.request().url()).pathname

    if (path === '/api/v1/maintenance') {
      maintenancePolls += 1
      // The first poll shows a 4 s old validation; every later poll moves the
      // validation far enough back that only a re-rendered payload can show it
      // (local ticking alone cannot reach 30 s within the test).
      const ageSeconds = maintenancePolls === 1 ? 4 : 30 + maintenancePolls
      const now = Date.now()
      const validatedAt = new Date(now - ageSeconds * 1000).toISOString()
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(
          active
            ? {
                active: true,
                startedAt: new Date(now - 60_000).toISOString(),
                serverTime: new Date(now).toISOString(),
                steps: [
                  {
                    name: 'connect',
                    status: 'done',
                    startedAt: new Date(now - 60_000).toISOString(),
                    finishedAt: new Date(now - 59_000).toISOString(),
                    lastValidatedAt: new Date(now - 1_000).toISOString(),
                  },
                  {
                    name: 'V33__measurements_id_bigint',
                    status: 'running',
                    startedAt: new Date(now - 50_000).toISOString(),
                    finishedAt: null,
                    lastValidatedAt: validatedAt,
                  },
                  {
                    name: 'V34__measurements_id_swap',
                    status: 'pending',
                    startedAt: null,
                    finishedAt: null,
                    lastValidatedAt: null,
                  },
                ],
              }
            : { active: false, serverTime: new Date(now).toISOString() },
        ),
      })
      return
    }

    if (active) {
      await route.fulfill({
        status: 503,
        contentType: 'application/json',
        headers: { 'Retry-After': '5' },
        body: JSON.stringify(MAINTENANCE_BODY),
      })
      return
    }
    // The window is over; answer the SPA's payloads with a benign empty shape
    // so the requested route renders instead of bouncing back.
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ items: [], _links: {} }),
    })
  }

  await page.route('**/api/v1/**', gate)
  await page.route('**/api/bff/**', gate)

  await page.goto('/data-sources', { waitUntil: 'domcontentloaded' })

  // The 503 on the first payload fetch enters the maintenance page.
  await expect(page).toHaveURL(/\/maintenance$/)
  await expect(page.getByTestId('maintenance-page')).toBeVisible()
  await expect(page.getByText('V33__measurements_id_bigint')).toBeVisible()
  await expect(page.getByText('V34__measurements_id_swap')).toBeVisible()

  const age = page.getByTestId('maintenance-age')
  await expect(age).toHaveText(/updated [4-9] s ago/)
  // Second poll: the payload's validation is 30+ s old now, so the rendered age
  // can only change through a new poll (the local tick adds seconds, not 30).
  await expect(age).toHaveText(/updated 3\d s ago/, { timeout: 10_000 })
  await expect.poll(() => maintenancePolls).toBeGreaterThan(1)

  // The window ends; the page returns to the route the user asked for by
  // itself (stashed before the redirect).
  active = false
  await expect(page).toHaveURL(/\/data-sources$/, { timeout: 20_000 })
  await expect(page.getByTestId('maintenance-page')).toHaveCount(0)
})

test('a 502 from the edge proxy before the backend binds also enters the maintenance page', async ({
  page,
}) => {
  // Compose starts nginx with `depends_on: service_started`, so in the seconds
  // before the backend binds nginx answers 502 (HTML, no maintenance payload).
  // The wrapper must treat it as the window just like the gate's 503.
  const gate = async (route: Route) => {
    const path = new URL(route.request().url()).pathname
    if (path === '/api/v1/maintenance') {
      const now = Date.now()
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          active: true,
          startedAt: new Date(now - 60_000).toISOString(),
          serverTime: new Date(now).toISOString(),
          steps: [
            {
              name: 'connect',
              status: 'done',
              startedAt: new Date(now - 60_000).toISOString(),
              finishedAt: new Date(now - 59_000).toISOString(),
              lastValidatedAt: new Date(now - 1_000).toISOString(),
            },
            {
              name: 'V33__measurements_id_bigint',
              status: 'running',
              startedAt: new Date(now - 50_000).toISOString(),
              finishedAt: null,
              lastValidatedAt: null,
            },
          ],
        }),
      })
      return
    }
    await route.fulfill({
      status: 502,
      contentType: 'text/html',
      body: '<html><body>502 Bad Gateway</body></html>',
    })
  }

  await page.route('**/api/v1/**', gate)
  await page.route('**/api/bff/**', gate)

  await page.goto('/data-sources', { waitUntil: 'domcontentloaded' })

  await expect(page).toHaveURL(/\/maintenance$/)
  await expect(page.getByTestId('maintenance-page')).toBeVisible()
  // No heartbeat has been claimed, so the running step must say it is waiting.
  await expect(page.getByTestId('maintenance-waiting')).toHaveText('waiting for the first check')
})
