import { ok } from '@/test-utils/http'
import { render, screen, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { DatabaseStorageSection } from './DatabaseStorageSection'
import type { DatabaseStorage } from './types'

/// A footprint shaped like the real one: `measurements` dominates, the rollups
/// follow and one small relation is collapsed into the "other" row.
const STORAGE: DatabaseStorage = {
  database_size_bytes: 3_650_722_201,
  table_size_bytes: 3_500_000_000,
  table_count: 4,
  tables: [
    {
      name: 'measurements',
      total_bytes: 3_400_000_000,
      heap_bytes: 2_100_000_000,
      index_bytes: 1_300_000_000,
      row_estimate: 42_000_000,
      dead_tuples: 0,
      last_autovacuum: '2026-09-03T04:12:00Z',
    },
    {
      name: 'measurement_daily',
      total_bytes: 60_000_000,
      heap_bytes: 40_000_000,
      index_bytes: 20_000_000,
      row_estimate: 1500,
      dead_tuples: 12,
      last_autovacuum: null,
    },
    {
      name: 'measurement_hourly',
      total_bytes: 38_000_000,
      heap_bytes: 25_000_000,
      index_bytes: 13_000_000,
      row_estimate: 900,
      dead_tuples: 0,
      last_autovacuum: null,
    },
  ],
  other_tables_bytes: 2_000_000,
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('DatabaseStorageSection', () => {
  it('names each table by what it holds, with its size and share', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(ok(STORAGE)))

    render(<DatabaseStorageSection />)

    expect(await screen.findByText('Storage')).toBeInTheDocument()
    // The total sits in the section header; there is no second "Database total"
    // row repeating the same number.
    expect(screen.getByTestId('storage-total')).toHaveTextContent('3.4 GB')
    expect(screen.queryByText('Database total')).not.toBeInTheDocument()
    expect(screen.getByText('4 tables, shares of the table total.')).toBeInTheDocument()

    const rows = screen.getAllByRole('listitem')
    expect(rows).toHaveLength(4)
    // A reader sees what the rows *are*, not the relation names.
    expect(within(rows[0]).getByText('Raw measurements')).toBeInTheDocument()
    expect(within(rows[1]).getByText('Daily summaries')).toBeInTheDocument()
    expect(within(rows[2]).getByText('Hourly summaries')).toBeInTheDocument()
    expect(within(rows[0]).getByText('3.2 GB')).toBeInTheDocument()
    expect(within(rows[0]).getByText('97.1 %')).toBeInTheDocument()
    // The raw identifier stays reachable as a tooltip, not as the label.
    expect(within(rows[0]).getByTitle('measurements')).toBeInTheDocument()

    // The technical context line is gone: no heap/index split, no row estimate,
    // no dead tuples, no vacuum date.
    expect(screen.queryByText(/heap/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/dead/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/autovacuum/i)).not.toBeInTheDocument()

    expect(within(rows[3]).getByText('Other tables (1)')).toBeInTheDocument()
    expect(screen.getByText(/Space freed by deleted data is reclaimed later/)).toBeInTheDocument()
  })

  it('falls back to a humanised name for a table it does not know', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        ok({
          ...STORAGE,
          tables: [{ ...STORAGE.tables[0], name: 'some_new_table' }],
          table_count: 1,
          other_tables_bytes: 0,
        }),
      ),
    )

    render(<DatabaseStorageSection />)

    const row = (await screen.findAllByRole('listitem'))[0]
    expect(within(row).getByText('Some new table')).toBeInTheDocument()
  })

  it('draws no bar for a table with a 0 % share', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        ok({
          ...STORAGE,
          tables: [{ ...STORAGE.tables[0], total_bytes: 0, heap_bytes: 0, index_bytes: 0 }],
          table_count: 1,
          other_tables_bytes: 0,
        }),
      ),
    )

    render(<DatabaseStorageSection />)

    const row = (await screen.findAllByRole('listitem'))[0]
    expect(within(row).getByText('0 %')).toBeInTheDocument()
    expect(row.querySelector<HTMLElement>('[style]')?.style.width).toBe('0%')
  })

  it('shows a loading placeholder while the request is in flight', () => {
    vi.stubGlobal('fetch', vi.fn().mockReturnValue(new Promise(() => {})))

    render(<DatabaseStorageSection />)

    expect(screen.getByText('Loading…')).toBeInTheDocument()
    expect(screen.queryByText('Unavailable')).not.toBeInTheDocument()
  })

  it('shows Unavailable when the footprint cannot be read', async () => {
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('responded with 503')))

    render(<DatabaseStorageSection />)

    expect(await screen.findByText('Unavailable')).toBeInTheDocument()
    expect(screen.queryByText('Loading…')).not.toBeInTheDocument()
  })

  it('shows an empty state when the database reports no tables', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        ok({
          ...STORAGE,
          table_size_bytes: 0,
          table_count: 0,
          tables: [],
          other_tables_bytes: 0,
        }),
      ),
    )

    render(<DatabaseStorageSection />)

    expect(await screen.findByText('No table statistics available.')).toBeInTheDocument()
    // The database total is still reported, even without a table list.
    expect(screen.getByTestId('storage-total')).toHaveTextContent('3.4 GB')
  })

  it('renders a 0 % share and a zero-width bar when the table total is NaN', async () => {
    // JSON cannot carry NaN, so hand the parsed object to the component
    // directly: the defensive branch must still hold if a non-finite number
    // ever reaches `barWidth` (`NaN <= 0` is false, so `Number.isFinite` is
    // what keeps `(bytes / NaN) * 100` from rendering `NaN%`).
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        status: 200,
        json: async () => ({ ...STORAGE, table_size_bytes: Number.NaN }),
      }),
    )

    render(<DatabaseStorageSection />)

    const rows = await screen.findAllByRole('listitem')
    expect(within(rows[0]).getByText('0 %')).toBeInTheDocument()
    expect(rows[0].querySelector<HTMLElement>('[style]')?.style.width).toBe('0%')
  })
})
