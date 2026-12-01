import { ok } from '@/test-utils/http'
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  fetchDataSourceDetail,
  fetchDataSourceImports,
  fetchDataSourceStations,
  fetchDataSourceStatus,
  fetchDataSources,
  IMPORT_PAGE_SIZE,
  IMPORT_PAGE_SIZE_MAX,
  IMPORT_PAGE_SIZE_MIN,
  IMPORT_PAGE_SIZE_OPTIONS,
  parsePageParam,
  parsePageSizeParam,
} from './api'
import type {
  DataSourceDetail,
  DataSourceImports,
  DataSourceStations,
  DataSourceStatus,
  DataSourceSummary,
} from './types'

const SUMMARY: DataSourceSummary = {
  id: 'ms',
  name: 'Münster',
  provider_type: 'radvis',
  last_updated_at: '2026-01-01T10:00:00Z',
  station_count: 2,
  channel_count: 4,
  image_url: '/logos/ms.png',
  last_import: null,
}

const DETAIL: DataSourceDetail = {
  id: 'ms',
  name: 'Münster',
  provider_type: 'radvis',
  image_url: '/logos/ms.png',
  station_count: 2,
  channel_count: 4,
  last_updated_at: '2026-01-01T10:00:00Z',
  imported_until: null,
  first_data_at: null,
  last_data_at: null,
  has_historical: true,
  has_real_time: true,
  has_full_current_year: false,
  coverage_checked_until: '2027-01-01T00:00:00Z',
  last_import: null,
  aggregates_computed_at: '2026-01-01T10:05:00Z',
}

const STATIONS: DataSourceStations = {
  id: 'ms',
  name: 'Münster',
  stations: [{ id: 'st1', name: 'A-Station', latitude: 51.9, longitude: 7.6, status: 'active' }],
}

const STATUS: DataSourceStatus = { id: 'ms', last_import: null }

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('dataSources api', () => {
  describe('fetchDataSources', () => {
    it('fetches the overview and returns the wrapped items', async () => {
      const fetchMock = vi.fn().mockResolvedValue(ok({ items: [SUMMARY] }))
      vi.stubGlobal('fetch', fetchMock)

      const items = await fetchDataSources()

      expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources')
      expect(items).toEqual([SUMMARY])
    })

    it('rejects when the overview responds with a non-ok status', async () => {
      vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('nope', { status: 500 })))

      await expect(fetchDataSources()).rejects.toThrow('/api/bff/data-sources responded with 500')
    })
  })

  describe('fetchDataSourceDetail', () => {
    it('fetches the detail payload for the data-source id', async () => {
      const fetchMock = vi.fn().mockResolvedValue(ok(DETAIL))
      vi.stubGlobal('fetch', fetchMock)

      const detail = await fetchDataSourceDetail('ms')

      expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms')
      expect(detail).toEqual(DETAIL)
    })

    it('rejects when the detail responds with a non-ok status', async () => {
      vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('nope', { status: 404 })))

      await expect(fetchDataSourceDetail('ms')).rejects.toThrow(
        '/api/bff/data-sources/ms responded with 404',
      )
    })

    it('refuses a tainted data-source id without issuing a request (CSRF/SSRF guard)', async () => {
      const fetchMock = vi.fn().mockResolvedValue(ok(DETAIL))
      vi.stubGlobal('fetch', fetchMock)

      for (const id of ['../api/v1/admin', 'ms/imports', 'ms?x=1']) {
        await expect(fetchDataSourceDetail(id)).rejects.toThrow(
          'Refusing to use unsafe path segment',
        )
      }
      expect(fetchMock).not.toHaveBeenCalled()
    })
  })

  describe('fetchDataSourceStations', () => {
    it('fetches the map slice from its own endpoint', async () => {
      const fetchMock = vi.fn().mockResolvedValue(ok(STATIONS))
      vi.stubGlobal('fetch', fetchMock)

      const stations = await fetchDataSourceStations('ms')

      expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/stations')
      expect(stations).toEqual(STATIONS)
    })

    it('rejects when the stations endpoint fails', async () => {
      vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('nope', { status: 500 })))

      await expect(fetchDataSourceStations('ms')).rejects.toThrow(
        '/api/bff/data-sources/ms/stations responded with 500',
      )
    })

    it('refuses a tainted id without issuing a request', async () => {
      const fetchMock = vi.fn().mockResolvedValue(ok(STATIONS))
      vi.stubGlobal('fetch', fetchMock)

      await expect(fetchDataSourceStations('ms/imports')).rejects.toThrow(
        'Refusing to use unsafe path segment',
      )
      expect(fetchMock).not.toHaveBeenCalled()
    })
  })

  describe('fetchDataSourceStatus', () => {
    it('fetches the live run from its own endpoint', async () => {
      const fetchMock = vi.fn().mockResolvedValue(ok(STATUS))
      vi.stubGlobal('fetch', fetchMock)

      const status = await fetchDataSourceStatus('ms')

      expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/status')
      expect(status).toEqual(STATUS)
    })

    it('refuses a tainted id without issuing a request', async () => {
      const fetchMock = vi.fn().mockResolvedValue(ok(STATUS))
      vi.stubGlobal('fetch', fetchMock)

      await expect(fetchDataSourceStatus('../stations')).rejects.toThrow(
        'Refusing to use unsafe path segment',
      )
      expect(fetchMock).not.toHaveBeenCalled()
    })
  })

  describe('fetchDataSourceImports', () => {
    it('fetches the first import-run page with the default 0/10 window', async () => {
      const payload: DataSourceImports = {
        items: [],
        total: 0,
        offset: 0,
        limit: 10,
        average_duration_seconds: 60,
      }
      const fetchMock = vi.fn().mockResolvedValue(ok(payload))
      vi.stubGlobal('fetch', fetchMock)

      const imports = await fetchDataSourceImports('ms')

      expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/imports?offset=0&limit=10')
      expect(imports).toEqual(payload)
    })

    it('sends an explicit offset and limit', async () => {
      const payload: DataSourceImports = {
        items: [],
        total: 120,
        offset: 100,
        limit: 10,
        average_duration_seconds: null,
      }
      const fetchMock = vi.fn().mockResolvedValue(ok(payload))
      vi.stubGlobal('fetch', fetchMock)

      await fetchDataSourceImports('ms', 100, 10)

      expect(fetchMock).toHaveBeenCalledWith('/api/bff/data-sources/ms/imports?offset=100&limit=10')
    })

    it('rejects when the history responds with a non-ok status', async () => {
      vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('nope', { status: 500 })))

      await expect(fetchDataSourceImports('ms')).rejects.toThrow(
        '/api/bff/data-sources/ms/imports?offset=0&limit=10 responded with 500',
      )
    })
  })

  describe('parsePageSizeParam', () => {
    it('defaults to 10 when the parameter is absent', () => {
      expect(parsePageSizeParam(null)).toBe(IMPORT_PAGE_SIZE)
      expect(IMPORT_PAGE_SIZE).toBe(10)
    })

    it('accepts every preset', () => {
      for (const size of IMPORT_PAGE_SIZE_OPTIONS) {
        expect(parsePageSizeParam(String(size))).toBe(size)
      }
    })

    it('accepts a size that is not a preset', () => {
      expect(parsePageSizeParam('7')).toBe(7)
      expect(parsePageSizeParam(' 42 ')).toBe(42)
    })

    it('falls back to the default for garbage instead of throwing', () => {
      for (const raw of ['', 'abc', '12abc', '-5', '0', '1.5', 'NaN']) {
        expect(parsePageSizeParam(raw)).toBe(IMPORT_PAGE_SIZE)
      }
    })

    it('clamps to the API bounds', () => {
      expect(parsePageSizeParam('9999')).toBe(IMPORT_PAGE_SIZE_MAX)
      expect(parsePageSizeParam('501')).toBe(IMPORT_PAGE_SIZE_MAX)
      expect(parsePageSizeParam('1')).toBe(IMPORT_PAGE_SIZE_MIN)
    })
  })

  describe('parsePageParam', () => {
    it('defaults to the first page', () => {
      expect(parsePageParam(null)).toBe(1)
      expect(parsePageParam('')).toBe(1)
      expect(parsePageParam('0')).toBe(1)
      expect(parsePageParam('-3')).toBe(1)
      expect(parsePageParam('two')).toBe(1)
    })

    it('reads a 1-based page number', () => {
      expect(parsePageParam('1')).toBe(1)
      expect(parsePageParam('6')).toBe(6)
      expect(parsePageParam(' 12 ')).toBe(12)
    })
  })
})
