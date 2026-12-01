import { ok } from '@/test-utils/http'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { useEffect } from 'react'
import { MemoryRouter, useLocation } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { IMPORT_POLL_INTERVAL_MS } from './api'
import { ImportHistory } from './ImportHistory'
import type { DataSourceImport, DataSourceImports } from './types'

const RUNS: DataSourceImports = {
  total: 2,
  offset: 0,
  limit: 10,
  items: [
    {
      status: 'FINISHED',
      started_at: '2026-01-02T10:00:00Z',
      finished_at: '2026-01-02T11:00:00Z',
      duration_seconds: 3600,
      failure_message: null,
      warning_count: 1,
      error_count: 0,
      added_measurements: 120,
      added_stations: 2,
    },
    {
      status: 'FAILED',
      started_at: '2026-01-01T10:00:00Z',
      finished_at: '2026-01-01T10:01:00Z',
      duration_seconds: 60,
      failure_message: 'boom',
      warning_count: 0,
      error_count: 3,
      added_measurements: 0,
      added_stations: 0,
    },
  ],
  average_duration_seconds: 1830,
}

/// The current URL search string, kept up to date by a probe inside the router
/// (the component under test owns the URL, so the test cannot read it directly).
let currentSearch = ''

function SearchProbe() {
  const location = useLocation()
  useEffect(() => {
    currentSearch = location.search
  }, [location])
  return null
}

/// Renders the component inside a router: the page size and the page come from
/// the URL (issue #62), so every test starts by choosing one.
function renderHistory(entry = '/data-sources/ms') {
  return render(
    <MemoryRouter initialEntries={[entry]}>
      <ImportHistory dataSourceId="ms" />
      <SearchProbe />
    </MemoryRouter>,
  )
}

function rowsPerPage() {
  return screen.getByRole('combobox', { name: 'Rows per page' })
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
  localStorage.clear()
  currentSearch = ''
})

describe('ImportHistory', () => {
  it('renders the jobs table with the run facts and the average duration', async () => {
    const fetchMock = vi.fn().mockResolvedValue(ok(RUNS))
    vi.stubGlobal('fetch', fetchMock)
    renderHistory()

    expect(await screen.findByText('Import jobs')).toBeInTheDocument()
    expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/imports?offset=0&limit=10')
    expect(screen.getByText('Showing 1-2 of 2 import jobs')).toBeInTheDocument()
    expect(screen.getByText('Page 1 of 1')).toBeInTheDocument()
    expect(screen.getByText(/Average import duration:/)).toBeInTheDocument()
    expect(screen.getByText('30m 30s')).toBeInTheDocument()

    // Column headers.
    for (const header of [
      'Start time',
      'Duration',
      'Status',
      'Warnings',
      'Errors',
      'New measurements',
      'New stations',
    ]) {
      expect(screen.getByRole('columnheader', { name: header })).toBeInTheDocument()
    }

    // Row values.
    expect(screen.getByText('1h 0m')).toBeInTheDocument()
    expect(screen.getByText('FINISHED')).toBeInTheDocument()
    expect(screen.getByText('FAILED')).toBeInTheDocument()
    expect(screen.getByText('120')).toBeInTheDocument()
    expect(screen.getByText('2')).toBeInTheDocument()
  })

  it('defaults to 10 rows per page and offers the presets', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(ok(page(0, 10, 55))))
    renderHistory()

    expect(await screen.findByText('Showing 1-10 of 55 import jobs')).toBeInTheDocument()
    expect(screen.getByText('Page 1 of 6')).toBeInTheDocument()
    expect(screen.getAllByTestId('import-run-row')).toHaveLength(10)

    const select = rowsPerPage()
    expect(select).toHaveValue('10')
    expect([...select.querySelectorAll('option')].map((option) => option.value)).toEqual([
      '10',
      '25',
      '50',
      '100',
    ])
  })

  it('writes the chosen page size into the URL and refetches from the first page', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(ok(page(20, 10, 55)))
      .mockResolvedValueOnce(ok(page(0, 25, 55, 25)))
    vi.stubGlobal('fetch', fetchMock)
    // Start on page 3 so the size change has a page to reset.
    renderHistory('/data-sources/ms?page=3')

    expect(await screen.findByText('Page 3 of 6')).toBeInTheDocument()

    fireEvent.change(rowsPerPage(), { target: { value: '25' } })

    await waitFor(() => expect(currentSearch).toBe('?page_size=25'))
    await waitFor(() =>
      expect(fetchMock).toHaveBeenLastCalledWith(
        '/api/bff/data-sources/ms/imports?offset=0&limit=25',
      ),
    )
    expect(await screen.findByText('Showing 1-25 of 55 import jobs')).toBeInTheDocument()
    expect(screen.getByText('Page 1 of 3')).toBeInTheDocument()
  })

  it('restores the page size and the page from a shared URL', async () => {
    const fetchMock = vi.fn().mockResolvedValue(ok(page(25, 25, 55, 25)))
    vi.stubGlobal('fetch', fetchMock)
    renderHistory('/data-sources/ms?page_size=25&page=2')

    expect(await screen.findByText('Page 2 of 3')).toBeInTheDocument()
    expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/imports?offset=25&limit=25')
    expect(rowsPerPage()).toHaveValue('25')
  })

  it('honours a page size that is not one of the presets', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(ok(page(0, 7, 55, 7))))
    renderHistory('/data-sources/ms?page_size=7')

    expect(await screen.findByText('Showing 1-7 of 55 import jobs')).toBeInTheDocument()
    const select = rowsPerPage()
    expect(select).toHaveValue('7')
    // The select shows the requested value instead of silently snapping to a preset.
    expect([...select.querySelectorAll('option')].map((option) => option.value)).toEqual([
      '7',
      '10',
      '25',
      '50',
      '100',
    ])
  })

  it('falls back to the default for a non-numeric page size', async () => {
    const fetchMock = vi.fn().mockResolvedValue(ok(page(0, 10, 55)))
    vi.stubGlobal('fetch', fetchMock)
    renderHistory('/data-sources/ms?page_size=abc')

    expect(await screen.findByText('Page 1 of 6')).toBeInTheDocument()
    expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/imports?offset=0&limit=10')
  })

  it('clamps a page size above the API maximum', async () => {
    const fetchMock = vi.fn().mockResolvedValue(ok(page(0, 55, 55, 500)))
    vi.stubGlobal('fetch', fetchMock)
    renderHistory('/data-sources/ms?page_size=9999')

    expect(await screen.findByText('Showing 1-55 of 55 import jobs')).toBeInTheDocument()
    expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/imports?offset=0&limit=500')
  })

  it('falls back to the last page when a shared URL points past the end', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(ok(page(980, 0, 55)))
      .mockResolvedValueOnce(ok(page(50, 5, 55)))
    vi.stubGlobal('fetch', fetchMock)
    renderHistory('/data-sources/ms?page=99')

    expect(await screen.findByText('Showing 51-55 of 55 import jobs')).toBeInTheDocument()
    await waitFor(() => expect(currentSearch).toBe('?page=6'))
    expect(screen.getByText('Page 6 of 6')).toBeInTheDocument()
  })

  it('pages through the history with Previous and Next, keeping the page in the URL', async () => {
    const firstPage = page(0, 10, 55)
    const secondPage = page(10, 10, 55)
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(ok(firstPage))
      .mockResolvedValueOnce(ok(secondPage))
      .mockResolvedValueOnce(ok(firstPage))
    vi.stubGlobal('fetch', fetchMock)
    renderHistory()

    expect(await screen.findByText('Showing 1-10 of 55 import jobs')).toBeInTheDocument()
    expect(screen.getByText('Page 1 of 6')).toBeInTheDocument()
    expect(screen.getAllByTestId('import-run-row')).toHaveLength(10)
    expect(screen.getByRole('button', { name: 'Previous' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Next' })).toBeEnabled()

    fireEvent.click(screen.getByRole('button', { name: 'Next' }))

    expect(await screen.findByText('Showing 11-20 of 55 import jobs')).toBeInTheDocument()
    expect(screen.getByText('Page 2 of 6')).toBeInTheDocument()
    await waitFor(() => expect(currentSearch).toBe('?page=2'))

    fireEvent.click(screen.getByRole('button', { name: 'Previous' }))

    expect(await screen.findByText('Showing 1-10 of 55 import jobs')).toBeInTheDocument()
    await waitFor(() => expect(currentSearch).toBe(''))
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
      '/api/bff/data-sources/ms/imports?offset=0&limit=10',
      '/api/bff/data-sources/ms/imports?offset=10&limit=10',
      '/api/bff/data-sources/ms/imports?offset=0&limit=10',
    ])
  })

  it('does not persist the page size anywhere besides the URL', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(ok(page(0, 10, 55))))
    renderHistory()

    expect(await screen.findByText('Page 1 of 6')).toBeInTheDocument()
    fireEvent.change(rowsPerPage(), { target: { value: '25' } })
    await waitFor(() => expect(currentSearch).toBe('?page_size=25'))

    // No hidden client state: the URL is the only place the choice lives.
    expect(localStorage).toHaveLength(0)
    expect(sessionStorage).toHaveLength(0)
    expect(document.cookie).toBe('')
  })

  it('polls a running run and updates its live counters until it finishes', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const running: DataSourceImport = {
      status: 'RUNNING',
      started_at: new Date().toISOString(),
      finished_at: null,
      duration_seconds: null,
      failure_message: null,
      warning_count: 1,
      error_count: 2,
      added_measurements: 3,
      added_stations: 4,
    }
    const finished: DataSourceImport = {
      ...running,
      status: 'FINISHED',
      finished_at: new Date().toISOString(),
      duration_seconds: 30,
      warning_count: 5,
      error_count: 6,
      added_measurements: 7,
      added_stations: 8,
    }
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        ok({ items: [running], total: 1, offset: 0, limit: 10, average_duration_seconds: null }),
      )
      .mockResolvedValueOnce(
        ok({ items: [finished], total: 1, offset: 0, limit: 10, average_duration_seconds: 30 }),
      )
    vi.stubGlobal('fetch', fetchMock)
    renderHistory()

    expect(await screen.findByText('RUNNING')).toBeInTheDocument()
    expect(screen.getByText('3')).toBeInTheDocument()
    expect(screen.getByText('4')).toBeInTheDocument()

    await act(async () => {
      vi.advanceTimersByTime(IMPORT_POLL_INTERVAL_MS)
    })

    expect(await screen.findByText('FINISHED')).toBeInTheDocument()
    expect(fetchMock).toHaveBeenCalledTimes(2)
    // The poll reuses the URL-derived window.
    expect(fetchMock).toHaveBeenLastCalledWith('/api/bff/data-sources/ms/imports?offset=0&limit=10')
    expect(screen.getByText('7')).toBeInTheDocument()
    expect(screen.getByText('8')).toBeInTheDocument()

    // Once no run is RUNNING the interval is cleared and no further poll happens.
    await act(async () => {
      vi.advanceTimersByTime(IMPORT_POLL_INTERVAL_MS)
    })
    expect(fetchMock).toHaveBeenCalledTimes(2)
  })

  it('shows Unknown when a terminal run has no duration', async () => {
    const run: DataSourceImport = {
      ...RUNS.items[1],
      duration_seconds: null,
    }
    vi.stubGlobal(
      'fetch',
      vi
        .fn()
        .mockResolvedValue(
          ok({ items: [run], total: 1, offset: 0, limit: 10, average_duration_seconds: null }),
        ),
    )
    renderHistory()

    expect(await screen.findByText('Unknown')).toBeInTheDocument()
    expect(screen.getByText('FAILED')).toBeInTheDocument()
  })

  it('ignores a late poll response after unmount', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const running: DataSourceImport = {
      ...RUNS.items[0],
      status: 'RUNNING',
      finished_at: null,
      duration_seconds: null,
      warning_count: 1,
      error_count: 2,
      added_measurements: 3,
      added_stations: 4,
    }
    let resolveSecond!: (response: Response) => void
    const second = new Promise<Response>((resolve) => {
      resolveSecond = resolve
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        ok({ items: [running], total: 1, offset: 0, limit: 10, average_duration_seconds: null }),
      )
      .mockReturnValueOnce(second)
    vi.stubGlobal('fetch', fetchMock)
    const { unmount } = renderHistory()

    expect(await screen.findByText('RUNNING')).toBeInTheDocument()
    await act(async () => {
      vi.advanceTimersByTime(IMPORT_POLL_INTERVAL_MS)
    })
    expect(fetchMock).toHaveBeenCalledTimes(2)

    unmount()
    await act(async () => {
      resolveSecond(ok(RUNS))
      await second
    })
    // The in-flight response must be ignored instead of updating unmounted state.
    expect(fetchMock).toHaveBeenCalledTimes(2)
  })

  it('shows the empty state when there are no runs yet', async () => {
    vi.stubGlobal(
      'fetch',
      vi
        .fn()
        .mockResolvedValue(
          ok({ items: [], total: 0, offset: 0, limit: 10, average_duration_seconds: null }),
        ),
    )
    renderHistory()

    expect(await screen.findByText('No import jobs recorded yet.')).toBeInTheDocument()
    expect(screen.queryByText(/Average import duration:/)).not.toBeInTheDocument()
    expect(screen.queryByRole('navigation', { name: 'Import history pagination' })).toBeNull()
  })

  it('shows an error message when the history request fails', async () => {
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('network down')))
    renderHistory()

    expect(await screen.findByText('Could not load the import jobs.')).toBeInTheDocument()
  })
})

/// Builds one page of synthetic finished runs for the pagination tests. `limit`
/// is the window the server echoed back, which drives the page counter.
function page(offset: number, count: number, total: number, limit = 10): DataSourceImports {
  const items: DataSourceImport[] = Array.from({ length: count }, (_, index) => {
    const minute = String(index).padStart(2, '0')
    return {
      status: 'FINISHED',
      started_at: `2026-01-01T00:${minute}:00Z`,
      finished_at: `2026-01-01T01:${minute}:00Z`,
      duration_seconds: 3600,
      failure_message: null,
      warning_count: 0,
      error_count: 0,
      added_measurements: 0,
      added_stations: 0,
    }
  })
  return { items, total, offset, limit, average_duration_seconds: 3600 }
}
