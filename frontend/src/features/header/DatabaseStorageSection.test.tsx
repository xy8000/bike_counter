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
  it('shows the database total, the biggest tables with their share and the context', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(ok(STORAGE)))

    render(<DatabaseStorageSection />)

    expect(await screen.findByText('Storage')).toBeInTheDocument()
    expect(screen.getByText('Database total')).toBeInTheDocument()
    expect(screen.getByText('3.4 GB')).toBeInTheDocument()
    expect(screen.getByText(/3.3 GB in 4 tables/)).toBeInTheDocument()

    const rows = screen.getAllByRole('listitem')
    expect(rows).toHaveLength(4)
    expect(within(rows[0]).getByText('measurements')).toBeInTheDocument()
    expect(within(rows[0]).getByText('3.2 GB')).toBeInTheDocument()
    expect(within(rows[0]).getByText('97.1 %')).toBeInTheDocument()
    // Heap/index split plus the row, dead-tuple and autovacuum context; the
    // "incl. TOAST/FSM/VM" note explains why the total is larger than the two.
    expect(
      within(rows[0]).getByText(/heap 2 GB · index 1.2 GB · incl\. TOAST\/FSM\/VM/),
    ).toBeInTheDocument()
    expect(within(rows[0]).getByText(/≈ 42\.000\.000 rows/)).toBeInTheDocument()

    // A table that was never autovacuumed says so instead of showing a date.
    expect(within(rows[1]).getByText(/never autovacuumed/)).toBeInTheDocument()
    expect(within(rows[3]).getByText('Other tables (1)')).toBeInTheDocument()

    expect(screen.getByText(/Postgres never shrinks a relation file/)).toBeInTheDocument()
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
    expect(screen.getByText('3.4 GB')).toBeInTheDocument()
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
