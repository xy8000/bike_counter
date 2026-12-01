import { ok } from '@/test-utils/http'
import { act, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { TrendSettingsProvider } from '../settings/TrendSettingsContext'
import { IMPORT_POLL_INTERVAL_MS } from './api'
import { DataSourceDetail } from './DataSourceDetail'
import type {
  DataSourceDetail as DataSourceDetailType,
  DataSourceImport,
  DataSourceStations,
} from './types'

const GLOBAL_SUMMARY = {
  station_count: 4,
  channel_count: 8,
  bikes_last_day_total: 120,
  last_update: null,
}

/// A promise a test resolves explicitly, so a section can be held pending while
/// the rest of the page is asserted.
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((settle) => {
    resolve = settle
  })
  return { promise, resolve }
}

function importRun(overrides: Partial<DataSourceImport> = {}): DataSourceImport {
  return {
    status: 'FINISHED',
    started_at: '2026-01-02T10:00:00Z',
    finished_at: '2026-01-02T11:02:05Z',
    duration_seconds: 3725,
    failure_message: null,
    warning_count: 2,
    error_count: 0,
    added_measurements: 0,
    added_stations: 0,
    ...overrides,
  }
}

function detail(overrides: Partial<DataSourceDetailType> = {}): DataSourceDetailType {
  return {
    id: 'ms',
    name: 'Münster',
    provider_type: 'radvis',
    image_url: '/logos/ms.png',
    station_count: 3,
    channel_count: 6,
    last_updated_at: '2026-01-02T12:00:00Z',
    imported_until: '2026-01-02T11:00:00Z',
    first_data_at: '2020-01-01T00:00:00Z',
    last_data_at: '2026-01-02T11:00:00Z',
    has_historical: true,
    has_real_time: true,
    has_full_current_year: false,
    coverage_checked_until: '2027-01-01T00:00:00Z',
    last_import: importRun(),
    aggregates_computed_at: '2026-01-02T11:02:06Z',
    ...overrides,
  }
}

function stationsPayload(): DataSourceStations {
  return {
    id: 'ms',
    name: 'Münster',
    stations: [
      { id: 'st1', name: 'A-Station', latitude: 51.96, longitude: 7.63, status: 'active' },
      { id: 'st2', name: 'B-Station', latitude: 51.97, longitude: 7.64, status: 'inactive' },
    ],
  }
}

type Responder = () => Promise<Response> | Response

/// A fetch double routing the four data-source requests (detail, stations,
/// status, imports) independently, plus the map/header support requests. Every
/// requested path is recorded so a test can assert *when* each section asked.
function makeServer(
  handlers: {
    detail?: Responder
    stations?: Responder
    status?: Responder
    imports?: Responder
  } = {},
) {
  const requests: string[] = []
  const mock = vi.fn((input: unknown): Promise<Response> => {
    const url = String(input)
    requests.push(url)
    const respond = (handler: Responder | undefined, fallback: () => Response) =>
      Promise.resolve(handler ? handler() : fallback())

    if (url.includes('/imports')) {
      return respond(handlers.imports, () =>
        ok({ items: [], total: 0, offset: 0, limit: 10, average_duration_seconds: null }),
      )
    }
    if (url.endsWith('/stations')) {
      return respond(handlers.stations, () => ok(stationsPayload()))
    }
    if (url.endsWith('/status')) {
      return respond(handlers.status, () => ok({ id: 'ms', last_import: null }))
    }
    if (url.endsWith('/api/bff/data-sources/ms')) {
      return respond(handlers.detail, () => ok(detail()))
    }
    // The BaseMap tiles-readiness probe: the archive is served so the preview
    // map mounts under jsdom.
    if (url.includes('/tiles/map.pmtiles')) {
      return Promise.resolve(new Response(null, { status: 200 }))
    }
    if (url.includes('/styles/basemap.json')) {
      return Promise.resolve(ok({ sources: {} }))
    }
    if (url.includes('/api/bff/global-summary')) {
      return Promise.resolve(ok(GLOBAL_SUMMARY))
    }
    return Promise.reject(new Error(`unexpected url: ${url}`))
  })
  vi.stubGlobal('fetch', mock)
  return { mock, requests }
}

function renderDetail() {
  return render(
    <MemoryRouter initialEntries={['/data-sources/ms']}>
      <TrendSettingsProvider>
        <Routes>
          <Route path="/data-sources/:dataSourceId" element={<DataSourceDetail />} />
          <Route path="*" element={null} />
        </Routes>
      </TrendSettingsProvider>
    </MemoryRouter>,
  )
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe('DataSourceDetail', () => {
  it('paints the map while the aggregate payload is still pending', async () => {
    const pendingDetail = deferred<Response>()
    makeServer({ detail: () => pendingDetail.promise })
    renderDetail()

    // The map's own payload resolved: its markers are on screen even though the
    // detail response has not been produced yet.
    expect(await screen.findByLabelText('Münster stations map')).toBeInTheDocument()
    expect(await screen.findByAltText('A-Station')).toBeInTheDocument()
    expect(screen.getByAltText('B-Station')).toBeInTheDocument()

    // …and the aggregate part is still the skeleton.
    expect(screen.queryByRole('heading', { name: 'Data overview' })).not.toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: 'Münster' })).not.toBeInTheDocument()

    await act(async () => {
      pendingDetail.resolve(ok(detail()))
    })
    expect(await screen.findByRole('heading', { name: 'Münster' })).toBeInTheDocument()
  })

  it('requests the import history without waiting for the detail payload', async () => {
    const pendingDetail = deferred<Response>()
    const { requests } = makeServer({ detail: () => pendingDetail.promise })
    renderDetail()

    expect(await screen.findByRole('heading', { name: 'Import jobs' })).toBeInTheDocument()
    expect(requests.some((url) => url.includes('/api/bff/data-sources/ms/imports'))).toBe(true)

    await act(async () => {
      pendingDetail.resolve(ok(detail()))
    })
  })

  it('shows the aggregate skeleton only, while every section is pending', () => {
    makeServer({
      detail: () => new Promise<Response>(() => {}),
      stations: () => new Promise<Response>(() => {}),
      status: () => new Promise<Response>(() => {}),
    })
    const { container } = renderDetail()

    expect(screen.getByRole('link', { name: 'Back to data sources' })).toBeInTheDocument()
    expect(container.querySelector('[data-slot="skeleton"]')).not.toBeNull()
    expect(screen.queryByRole('heading', { name: 'Münster' })).not.toBeInTheDocument()
  })

  it('renders the loaded detail with its badges, cards and the "as of" label', async () => {
    makeServer()
    renderDetail()

    expect(await screen.findByRole('heading', { name: 'Münster' })).toBeInTheDocument()
    expect(screen.getByAltText('Münster')).toHaveAttribute('src', '/logos/ms.png')
    expect(screen.getByText('radvis')).toBeInTheDocument()
    expect(screen.getByText(/^Updated /)).toBeInTheDocument()

    // Feature badges: available + missing capability.
    expect(screen.getByText('Historical data')).toBeInTheDocument()
    expect(screen.getByText('Real-time data')).toBeInTheDocument()
    expect(screen.getByText('No full current year coverage')).toBeInTheDocument()

    // The provided stations render as map markers.
    expect(screen.getByLabelText('Münster stations map')).toBeInTheDocument()
    expect(await screen.findByAltText('A-Station')).toBeInTheDocument()
    expect(screen.getByAltText('B-Station')).toBeInTheDocument()

    // Data-Overview stat cards.
    expect(screen.getByRole('heading', { name: 'Data overview' })).toBeInTheDocument()
    expect(screen.getByText('Stations')).toBeInTheDocument()
    expect(screen.getByText('Channels')).toBeInTheDocument()
    expect(screen.getByText('First data from')).toBeInTheDocument()
    expect(screen.getByText('Data imported until')).toBeInTheDocument()
    expect(screen.getByText('Last import')).toBeInTheDocument()
    expect(screen.getByText('Import duration')).toBeInTheDocument()
    expect(screen.getByText('Warnings (last import)')).toBeInTheDocument()
    expect(screen.getByText('Errors (last import)')).toBeInTheDocument()

    // Last import status + the formatted duration (3725s = 1h 2m).
    expect(screen.getByText('Finished')).toBeInTheDocument()
    expect(screen.getByText('1h 2m')).toBeInTheDocument()

    // The aggregates are not live: the payload says when they were computed.
    expect(screen.getByTestId('aggregates-as-of')).toHaveTextContent(/^Numbers as of /)
  })

  it('keeps the map and the import table when only the detail request fails', async () => {
    makeServer({ detail: () => Promise.reject(new Error('detail failed')) })
    renderDetail()

    expect(await screen.findByText('Could not load the data source.')).toBeInTheDocument()
    expect(screen.getByText(/The data overview could not be loaded/)).toBeInTheDocument()
    // The logo cell shows a static placeholder, not a skeleton that pulses
    // forever next to the error.
    expect(screen.getByTestId('data-source-image-error')).toBeInTheDocument()
    // The independent sections still render.
    expect(await screen.findByLabelText('Münster stations map')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Import jobs' })).toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: 'Münster' })).not.toBeInTheDocument()
  })

  it('shows an inline error for the map when only the stations request fails', async () => {
    makeServer({ stations: () => Promise.reject(new Error('stations failed')) })
    renderDetail()

    expect(await screen.findByText('Could not load the station map.')).toBeInTheDocument()
    // The aggregates arrived normally.
    expect(await screen.findByRole('heading', { name: 'Münster' })).toBeInTheDocument()
    expect(screen.queryByText('Could not load the data source.')).not.toBeInTheDocument()
  })

  it('surfaces a failed last import with its failure message', async () => {
    makeServer({
      detail: () =>
        ok(
          detail({
            last_import: importRun({
              status: 'FAILED',
              failure_message: 'Connection refused',
              duration_seconds: 60,
            }),
          }),
        ),
    })
    renderDetail()

    expect(await screen.findByRole('heading', { name: 'Münster' })).toBeInTheDocument()
    // The failure message is concatenated into the alert paragraph.
    expect(screen.getByText(/The last import failed: Connection refused/)).toBeInTheDocument()
    expect(screen.getByText('Failed')).toBeInTheDocument()
  })

  it('shows an unknown import duration for a run that has not finished', async () => {
    makeServer({
      detail: () =>
        ok(
          detail({
            last_import: importRun({
              status: 'RUNNING',
              finished_at: null,
              duration_seconds: null,
              warning_count: 0,
              error_count: 0,
            }),
          }),
        ),
    })
    renderDetail()

    expect(await screen.findByRole('heading', { name: 'Münster' })).toBeInTheDocument()
    expect(screen.getByText(/Running/)).toBeInTheDocument()
    expect(screen.getByText('Unknown')).toBeInTheDocument()
  })

  it('shows "Never imported" and a dash when there is no last import', async () => {
    makeServer({ detail: () => ok(detail({ last_import: null })) })
    renderDetail()

    expect(await screen.findByRole('heading', { name: 'Münster' })).toBeInTheDocument()
    expect(screen.getByText('Never imported')).toBeInTheDocument()
    expect(screen.getByText('—')).toBeInTheDocument()
  })

  it('polls the status endpoint and refreshes the aggregates when the run finishes', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const running = importRun({
      status: 'RUNNING',
      started_at: '2026-01-03T10:00:00Z',
      finished_at: null,
      duration_seconds: null,
      warning_count: 1,
      error_count: 2,
      added_measurements: 3,
      added_stations: 4,
    })
    const finished = importRun({
      ...running,
      status: 'FINISHED',
      finished_at: '2026-01-03T10:00:30Z',
      duration_seconds: 30,
      warning_count: 7,
      error_count: 8,
    })
    let statusCalls = 0
    let detailCalls = 0
    const { requests } = makeServer({
      // The first read sees the run in flight; every poll afterwards the finished run.
      status: () => ok({ id: 'ms', last_import: statusCalls++ === 0 ? running : finished }),
      // The stored snapshot still describes the previous run until the page asks again.
      detail: () => {
        detailCalls += 1
        return ok(detail({ last_import: detailCalls > 1 ? finished : importRun() }))
      },
    })
    renderDetail()

    expect(await screen.findByText(/Running/)).toBeInTheDocument()
    expect(screen.getByText('1')).toBeInTheDocument()

    await act(async () => {
      vi.advanceTimersByTime(IMPORT_POLL_INTERVAL_MS)
    })

    expect(await screen.findByText('Finished')).toBeInTheDocument()
    expect(screen.getByText('7')).toBeInTheDocument()
    expect(screen.getByText('8')).toBeInTheDocument()
    // The finished run landed after the snapshot: the aggregates were refetched
    // (and the map with them), instead of re-reading the detail every 5 s.
    expect(detailCalls).toBe(2)
    expect(requests.filter((url) => url.endsWith('/stations'))).toHaveLength(2)
    expect(requests.filter((url) => url.endsWith('/api/bff/data-sources/ms'))).toHaveLength(2)
  })

  it('keeps polling until the refreshed payload carries the finished run', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const running = importRun({
      status: 'RUNNING',
      started_at: '2026-01-03T10:00:00Z',
      finished_at: null,
      duration_seconds: null,
    })
    const finished = importRun({
      ...running,
      status: 'FINISHED',
      finished_at: '2026-01-03T10:00:30Z',
      duration_seconds: 30,
    })
    let statusCalls = 0
    let detailCalls = 0
    makeServer({
      // The first read sees the run in flight; every poll afterwards the
      // finished run.
      status: () => ok({ id: 'ms', last_import: statusCalls++ === 0 ? running : finished }),
      // The job finalizes the run *before* it preloads the snapshot, so the
      // first two reads after the status flips still answer with the previous
      // run's numbers.
      detail: () => {
        detailCalls += 1
        return ok(
          detailCalls < 3
            ? detail()
            : detail({ station_count: 11, channel_count: 12, last_import: finished }),
        )
      },
    })
    renderDetail()

    expect(await screen.findByText(/Running/)).toBeInTheDocument()

    await act(async () => {
      vi.advanceTimersByTime(IMPORT_POLL_INTERVAL_MS)
    })
    expect(await screen.findByText('Finished')).toBeInTheDocument()
    // The first refresh still saw the old snapshot: the run is not marked
    // handled and the page keeps polling instead of stopping on stale numbers.
    await waitFor(() => expect(detailCalls).toBe(2))

    await act(async () => {
      vi.advanceTimersByTime(IMPORT_POLL_INTERVAL_MS)
    })

    // The third read carries the finalized numbers, and the cards show them.
    expect(await screen.findByText('11')).toBeInTheDocument()
    expect(screen.getByText('12')).toBeInTheDocument()
    expect(detailCalls).toBe(3)
  })

  it('stops refreshing after a few attempts when the payload never converges', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const running = importRun({ status: 'RUNNING', started_at: '2026-01-03T10:00:00Z' })
    const finished = importRun({ ...running, status: 'FINISHED' })
    let statusCalls = 0
    let detailCalls = 0
    makeServer({
      status: () => ok({ id: 'ms', last_import: statusCalls++ === 0 ? running : finished }),
      // The detail request keeps answering with the previous run.
      detail: () => {
        detailCalls += 1
        return ok(detail())
      },
    })
    renderDetail()

    expect(await screen.findByText(/Running/)).toBeInTheDocument()
    for (let tick = 0; tick < 6; tick += 1) {
      await act(async () => {
        vi.advanceTimersByTime(IMPORT_POLL_INTERVAL_MS)
      })
    }

    // The bounded counter (3 attempts) stops the loop: the initial read plus at
    // most three refreshes, instead of one request per poll forever.
    expect(detailCalls).toBeLessThanOrEqual(4)
    expect(screen.getByText('Stations')).toBeInTheDocument()
  })
})
