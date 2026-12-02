import { StrictMode } from 'react'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { MaintenancePage } from './MaintenancePage'
import {
  MAINTENANCE_RETURN_KEY,
  type MaintenanceSnapshot,
  type MaintenanceStep,
} from '@/lib/maintenance'

const SERVER_TIME = '2026-12-03T09:14:31.226Z'
const LAST_VALIDATED = '2026-12-03T09:14:27.226Z'

function step(
  overrides: Partial<MaintenanceStep> & Pick<MaintenanceStep, 'name'>,
): MaintenanceStep {
  return {
    status: 'pending',
    startedAt: null,
    finishedAt: null,
    lastValidatedAt: null,
    ...overrides,
  }
}

function activeSnapshot(): MaintenanceSnapshot {
  return {
    active: true,
    startedAt: '2026-12-03T09:12:04.011Z',
    serverTime: SERVER_TIME,
    steps: [
      step({
        name: 'connect',
        status: 'done',
        startedAt: '2026-12-03T09:12:04.011Z',
        finishedAt: '2026-12-03T09:12:05.000Z',
        lastValidatedAt: '2026-12-03T09:12:05.000Z',
      }),
      step({
        name: 'V33__measurements_id_bigint',
        status: 'running',
        startedAt: '2026-12-03T09:12:05.400Z',
        lastValidatedAt: LAST_VALIDATED,
      }),
      step({ name: 'V34__measurements_id_swap' }),
    ],
  }
}

function idleSnapshot(): MaintenanceSnapshot {
  return { active: false, serverTime: SERVER_TIME }
}

function jsonResponse(payload: MaintenanceSnapshot): Response {
  return new Response(JSON.stringify(payload), { status: 200 })
}

/// Stubs `fetch` for the maintenance endpoint with the given sequence; the last
/// payload repeats for every later poll.
function stubMaintenance(...payloads: MaintenanceSnapshot[]) {
  const mock = vi.fn()
  for (const payload of payloads) mock.mockResolvedValueOnce(jsonResponse(payload))
  mock.mockResolvedValue(jsonResponse(payloads[payloads.length - 1]))
  vi.stubGlobal('fetch', mock)
  return mock
}

function renderPage(props: { pollIntervalMs?: number; clockIntervalMs?: number } = {}) {
  return render(
    <MemoryRouter initialEntries={['/maintenance']}>
      <Routes>
        <Route path="/maintenance" element={<MaintenancePage {...props} />} />
        <Route path="/summary" element={<div>summary page</div>} />
        <Route path="/" element={<div>home page</div>} />
      </Routes>
    </MemoryRouter>,
  )
}

beforeEach(() => {
  sessionStorage.clear()
})

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe('MaintenancePage', () => {
  it('renders the ordered steps, highlights the running one and shows its age', async () => {
    stubMaintenance(activeSnapshot())
    renderPage()

    await screen.findByText('V33__measurements_id_bigint')

    const steps = screen.getAllByTestId('maintenance-step')
    expect(steps).toHaveLength(3)
    expect(steps[0]).toHaveAttribute('data-status', 'done')
    expect(steps[1]).toHaveAttribute('data-status', 'running')
    expect(steps[1]).toHaveAttribute('aria-current', 'step')
    expect(steps[2]).toHaveAttribute('data-status', 'pending')
    expect(steps[1].className).toContain('border-primary')
    expect(steps[0].className).not.toContain('border-primary')
    expect(within(steps[1]).getByTestId('maintenance-age')).toHaveTextContent('updated 4 s ago')
    expect(within(steps[2]).queryByTestId('maintenance-age')).not.toBeInTheDocument()
  })

  it('waits for the first check instead of claiming an age before a heartbeat', async () => {
    const fresh = activeSnapshot()
    fresh.steps![1].lastValidatedAt = null
    stubMaintenance(fresh)

    renderPage()

    await screen.findByText('V33__measurements_id_bigint')
    expect(screen.getByTestId('maintenance-waiting')).toHaveTextContent(
      'waiting for the first check',
    )
    expect(screen.queryByTestId('maintenance-age')).not.toBeInTheDocument()
  })

  it('ticks the age locally between polls', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(new Date(SERVER_TIME))
    stubMaintenance(activeSnapshot())
    renderPage({ pollIntervalMs: 60_000 })

    // Flush the initial fetch and the state update it schedules.
    await act(async () => {
      await Promise.resolve()
    })

    const age = screen.getByTestId('maintenance-age')
    expect(age).toHaveTextContent('updated 4 s ago')

    // The clock interval fires every second; no new poll is needed for the
    // number to move.
    act(() => {
      vi.advanceTimersByTime(1000)
    })

    expect(screen.getByTestId('maintenance-age')).toHaveTextContent('updated 5 s ago')
  })

  it('shows the return action once active is false and returns to the stashed route by itself', async () => {
    sessionStorage.setItem(MAINTENANCE_RETURN_KEY, '/summary')
    stubMaintenance(activeSnapshot(), idleSnapshot())
    renderPage({ pollIntervalMs: 10 })

    await screen.findByText('Back to the app', undefined, { timeout: 2000 })
    expect(screen.getByText('Back to the app')).toBeInTheDocument()

    // The auto-return timer is 1.5 s; the app route must come back by itself.
    expect(
      await screen.findByText('summary page', undefined, { timeout: 4000 }),
    ).toBeInTheDocument()
  })

  it('keeps the stashed return target under StrictMode and returns by itself', async () => {
    // StrictMode double-invokes render and effects in development. Reading the
    // URL in a `useState` initializer would consume the key during render; the
    // effect+ref must read it exactly once and keep it across the mount cycle.
    sessionStorage.setItem(MAINTENANCE_RETURN_KEY, '/summary')
    const getItem = vi.spyOn(Storage.prototype, 'getItem')
    let polls = 0
    const mock = vi.fn().mockImplementation(() => {
      polls += 1
      return Promise.resolve(jsonResponse(polls <= 2 ? activeSnapshot() : idleSnapshot()))
    })
    vi.stubGlobal('fetch', mock)

    render(
      <StrictMode>
        <MemoryRouter initialEntries={['/maintenance']}>
          <Routes>
            <Route
              path="/maintenance"
              element={<MaintenancePage pollIntervalMs={10} clockIntervalMs={1000} />}
            />
            <Route path="/summary" element={<div>summary page</div>} />
            <Route path="/" element={<div>home page</div>} />
          </Routes>
        </MemoryRouter>
      </StrictMode>,
    )

    expect(
      await screen.findByText('summary page', undefined, { timeout: 4000 }),
    ).toBeInTheDocument()
    const returnUrlReads = getItem.mock.calls.filter(([key]) => key === MAINTENANCE_RETURN_KEY)
    expect(returnUrlReads).toHaveLength(1)
  })

  it('offers a working return action on a direct visit without a stashed route', async () => {
    stubMaintenance(idleSnapshot())
    renderPage()
    const user = userEvent.setup()

    await screen.findByText('Maintenance finished')
    await user.click(screen.getByRole('button', { name: 'Back to the app' }))

    expect(await screen.findByText('home page')).toBeInTheDocument()
  })

  it('keeps the last snapshot and explains the retry when a poll fails', async () => {
    const mock = vi.fn()
    mock.mockResolvedValueOnce(jsonResponse(activeSnapshot()))
    mock.mockRejectedValue(new Error('offline'))
    vi.stubGlobal('fetch', mock)
    renderPage({ pollIntervalMs: 10 })

    await screen.findByText('V33__measurements_id_bigint')
    await waitFor(() =>
      expect(screen.getByRole('status')).toHaveTextContent(/Connection to the server lost/),
    )
    expect(screen.getByText('V33__measurements_id_bigint')).toBeInTheDocument()
    expect(screen.getByTestId('maintenance-page')).toBeInTheDocument()
  })

  it('renders a failed step and explains that the server will retry', async () => {
    const failed = activeSnapshot()
    failed.steps = [
      step({ name: 'connect', status: 'done' }),
      step({ name: 'V33__measurements_id_bigint', status: 'failed' }),
    ]
    stubMaintenance(failed)
    renderPage()

    await screen.findByText('V33__measurements_id_bigint')

    expect(screen.getByRole('alert')).toHaveTextContent(/failed/)
    const steps = screen.getAllByTestId('maintenance-step')
    expect(steps[1]).toHaveAttribute('data-status', 'failed')
    expect(screen.queryByText('Maintenance finished')).not.toBeInTheDocument()
  })
})
