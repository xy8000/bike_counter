import { ok } from '@/test-utils/http'
import { renderHook, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { useDatabaseStorage } from './useDatabaseStorage'

const STORAGE = {
  database_size_bytes: 1024,
  table_size_bytes: 1024,
  table_count: 1,
  tables: [],
  other_tables_bytes: 0,
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('useDatabaseStorage', () => {
  it('loads the footprint once on mount', async () => {
    const fetchMock = vi.fn().mockResolvedValue(ok(STORAGE))
    vi.stubGlobal('fetch', fetchMock)

    const { result } = renderHook(() => useDatabaseStorage())

    expect(result.current.storage).toBeNull()
    expect(result.current.error).toBe(false)

    await waitFor(() => expect(result.current.storage).toEqual(STORAGE))
    expect(result.current.error).toBe(false)
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(fetchMock).toHaveBeenCalledWith('/api/bff/storage')
  })

  it('reports an error when the endpoint fails', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(ok({ error: 'nope' }, 503)))

    const { result } = renderHook(() => useDatabaseStorage())

    await waitFor(() => expect(result.current.error).toBe(true))
    expect(result.current.storage).toBeNull()
  })

  it('ignores a response that arrives after unmount', async () => {
    let resolve!: (response: Response) => void
    vi.stubGlobal(
      'fetch',
      vi.fn().mockReturnValue(
        new Promise<Response>((done) => {
          resolve = done
        }),
      ),
    )

    const { result, unmount } = renderHook(() => useDatabaseStorage())
    unmount()
    resolve(ok(STORAGE))

    // No state update is scheduled after unmount, so the hook keeps its
    // initial state instead of warning about an update on an unmounted tree.
    await Promise.resolve()
    expect(result.current.storage).toBeNull()
    expect(result.current.error).toBe(false)
  })
})
