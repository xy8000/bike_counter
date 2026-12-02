import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  MAINTENANCE_RETURN_KEY,
  MaintenanceModeError,
  enterMaintenance,
  fetchPayload,
  isMaintenancePayload,
  maintenanceNavigation,
  takeMaintenanceReturnUrl,
  validationAgeSeconds,
  type MaintenanceSnapshot,
} from './maintenance'

const SERVER_TIME = '2026-12-03T09:14:31.000Z'
const LAST_VALIDATED = '2026-12-03T09:14:27.000Z'

function snapshot(overrides: Partial<MaintenanceSnapshot> = {}): MaintenanceSnapshot {
  return {
    active: true,
    startedAt: '2026-12-03T09:12:04.011Z',
    serverTime: SERVER_TIME,
    steps: [
      {
        name: 'connect',
        status: 'done',
        startedAt: '2026-12-03T09:12:04.011Z',
        finishedAt: '2026-12-03T09:12:05.000Z',
        lastValidatedAt: '2026-12-03T09:12:05.000Z',
      },
      {
        name: 'V33__measurements_id_bigint',
        status: 'running',
        startedAt: '2026-12-03T09:12:05.400Z',
        finishedAt: null,
        lastValidatedAt: LAST_VALIDATED,
      },
    ],
    ...overrides,
  }
}

function maintenanceResponse(payload: unknown = snapshot()): Response {
  return new Response(JSON.stringify(payload), { status: 200 })
}

beforeEach(() => {
  sessionStorage.clear()
  window.history.replaceState({}, '', '/')
})

afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('isMaintenancePayload', () => {
  it('accepts only the gate body', () => {
    expect(isMaintenancePayload({ maintenance: true, retryAfterSeconds: 5 })).toBe(true)
    expect(isMaintenancePayload({ maintenance: false })).toBe(false)
    expect(isMaintenancePayload({})).toBe(false)
    expect(isMaintenancePayload(null)).toBe(false)
    expect(isMaintenancePayload('maintenance')).toBe(false)
  })
})

describe('enterMaintenance / takeMaintenanceReturnUrl', () => {
  it('stashes the current path and navigates to the maintenance page', () => {
    const assign = vi.spyOn(maintenanceNavigation, 'navigate').mockImplementation(() => {})
    window.history.replaceState({}, '', '/stations/s1?timeframe=week')

    enterMaintenance()

    expect(sessionStorage.getItem(MAINTENANCE_RETURN_KEY)).toBe('/stations/s1?timeframe=week')
    expect(assign).toHaveBeenCalledWith('/maintenance')
  })

  it('returns and clears the stashed path', () => {
    sessionStorage.setItem(MAINTENANCE_RETURN_KEY, '/summary?disabled=1')

    expect(takeMaintenanceReturnUrl()).toBe('/summary?disabled=1')
    expect(takeMaintenanceReturnUrl()).toBeNull()
  })

  it('refuses protocol-relative, backslash and control-character return targets', () => {
    for (const hostile of [
      '//evil.example/steal',
      '/\t//evil.example/steal',
      '/\\evil.example/steal',
      'https://evil.example/steal',
    ]) {
      sessionStorage.setItem(MAINTENANCE_RETURN_KEY, hostile)
      expect(takeMaintenanceReturnUrl(), hostile).toBeNull()
    }
  })

  it('accepts a root-relative same-origin path with its query', () => {
    sessionStorage.setItem(MAINTENANCE_RETURN_KEY, '/stations/s1?timeframe=week')

    expect(takeMaintenanceReturnUrl()).toBe('/stations/s1?timeframe=week')
  })
})

describe('fetchPayload', () => {
  it('returns a successful response untouched', async () => {
    const fetchMock = vi.fn().mockResolvedValue(maintenanceResponse({ value: 1 }))
    vi.stubGlobal('fetch', fetchMock)

    const response = await fetchPayload('/api/bff/version', 'version')

    expect(response.ok).toBe(true)
    expect(fetchMock).toHaveBeenCalledWith('/api/bff/version')
  })

  it('turns a maintenance 503 into the redirect', async () => {
    const assign = vi.spyOn(maintenanceNavigation, 'navigate').mockImplementation(() => {})
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response(JSON.stringify({ maintenance: true, retryAfterSeconds: 5 }), {
          status: 503,
        }),
      ),
    )

    await expect(fetchPayload('/api/bff/stations', 'stations')).rejects.toBeInstanceOf(
      MaintenanceModeError,
    )
    expect(sessionStorage.getItem(MAINTENANCE_RETURN_KEY)).toBe('/')
    expect(assign).toHaveBeenCalledWith('/maintenance')
  })

  it('keeps the normal error for a 503 that is not the gate', async () => {
    const assign = vi.spyOn(maintenanceNavigation, 'navigate').mockImplementation(() => {})
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(new Response(JSON.stringify({ error: 'down' }), { status: 503 })),
    )

    await expect(fetchPayload('/api/bff/stations', 'stations')).rejects.toThrow(
      'stations responded with 503',
    )
    expect(assign).not.toHaveBeenCalled()
    expect(sessionStorage.getItem(MAINTENANCE_RETURN_KEY)).toBeNull()
  })

  it('redirects on a network error (the backend port is not open yet)', async () => {
    const assign = vi.spyOn(maintenanceNavigation, 'navigate').mockImplementation(() => {})
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('Failed to fetch')))

    await expect(fetchPayload('/api/bff/stations', 'stations')).rejects.toThrow('Failed to fetch')
    expect(assign).toHaveBeenCalledWith('/maintenance')
  })

  it.each([502, 504])(
    'treats a %i from the edge proxy as the maintenance window',
    async (status) => {
      const assign = vi.spyOn(maintenanceNavigation, 'navigate').mockImplementation(() => {})
      vi.stubGlobal(
        'fetch',
        vi.fn().mockResolvedValue(
          new Response('<html>502 Bad Gateway</html>', {
            status,
            headers: { 'content-type': 'text/html' },
          }),
        ),
      )

      await expect(fetchPayload('/api/bff/stations', 'stations')).rejects.toBeInstanceOf(
        MaintenanceModeError,
      )
      expect(assign).toHaveBeenCalledWith('/maintenance')
      expect(sessionStorage.getItem(MAINTENANCE_RETURN_KEY)).toBe('/')
    },
  )

  it('does not redirect when the caller cancelled the request', async () => {
    const assign = vi.spyOn(maintenanceNavigation, 'navigate').mockImplementation(() => {})
    const aborted = new DOMException('The operation was aborted.', 'AbortError')
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(aborted))

    await expect(fetchPayload('/api/bff/stations', 'stations')).rejects.toBe(aborted)
    expect(assign).not.toHaveBeenCalled()
    expect(sessionStorage.getItem(MAINTENANCE_RETURN_KEY)).toBeNull()
  })
})

describe('validationAgeSeconds', () => {
  it('uses the server clock plus the locally elapsed time', () => {
    expect(validationAgeSeconds(snapshot(), 0, 0)).toBe(4)
    expect(validationAgeSeconds(snapshot(), 0, 2500)).toBe(6)
    // A negative local delta (clock skew) never makes the age negative.
    expect(validationAgeSeconds(snapshot(), 5000, 0)).toBe(4)
  })

  it('is null without a running step or a validation timestamp', () => {
    expect(validationAgeSeconds(snapshot({ steps: [] }), 0, 0)).toBeNull()
    const noValidation = snapshot()
    noValidation.steps![1].lastValidatedAt = null
    expect(validationAgeSeconds(noValidation, 0, 0)).toBeNull()
  })
})
