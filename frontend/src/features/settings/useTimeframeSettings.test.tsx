import { act, render, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { MemoryRouter, useSearchParams } from 'react-router-dom'
import {
  customRangeParams,
  useTimeframeSettings,
  withCustomRange,
  type TimeframeSettingsValue,
} from './useTimeframeSettings'

const COOKIE_KEY = 'bike-counter.trends.view'

interface Probe {
  settings: TimeframeSettingsValue
  search: string
}

// The hook is bound to a URL like the pages bind it to `useSearchParams`; the
// probe keeps the current value + serialized query so tests can assert both the
// exposed settings and what actually got written to the URL.
function Harness({ probe }: { probe: { current: Probe | null } }) {
  const [searchParams, setSearchParams] = useSearchParams()
  const settings = useTimeframeSettings(searchParams, setSearchParams)
  probe.current = { settings, search: searchParams.toString() }
  return null
}

function renderTimeframeSettings(initialQuery = '') {
  const probe: { current: Probe | null } = { current: null }
  render(
    <MemoryRouter initialEntries={[initialQuery ? `/?${initialQuery}` : '/']}>
      <Harness probe={probe} />
    </MemoryRouter>,
  )
  const read = () => {
    const current = probe.current
    if (!current) throw new Error('harness probe not initialised')
    return current
  }
  return { read }
}

function setViewCookie(value: Record<string, unknown>) {
  document.cookie = `${COOKIE_KEY}=${encodeURIComponent(JSON.stringify(value))}; Path=/`
}

function paramsOf(search: string) {
  return new URLSearchParams(search)
}

beforeEach(() => {
  localStorage.clear()
  document.cookie = `${COOKIE_KEY}=; Path=/; Max-Age=0`
})

describe('useTimeframeSettings URL parsing', () => {
  it('parses every fixed timeframe from the URL, with no stored resolution', () => {
    for (const timeframe of ['day', 'week', 'last_30_days', 'year']) {
      const { read } = renderTimeframeSettings(`timeframe=${timeframe}`)
      const settings = read().settings
      expect(settings.timeframe).toBe(timeframe)
      expect(settings.isIndividual).toBe(false)
      expect(settings.from).toBeNull()
      expect(settings.to).toBeNull()
      expect(settings.compare).toBe(false)
      expect(settings.exclude).toBe(false)
      // Nothing persisted: the page derives the finest available level. The
      // implicit default is not a stored pair.
      expect(settings.resolution).toBeNull()
    }
  })

  it('parses the individual timeframe with its range, compare, exclude and resolution', () => {
    const { read } = renderTimeframeSettings(
      'timeframe=individual&from=2024-01-01&to=2024-02-10&compare=1&exclude_new_stations=1&resolution=low',
    )
    const settings = read().settings
    expect(settings.timeframe).toBe('individual')
    expect(settings.isIndividual).toBe(true)
    expect(settings.from).toBe('2024-01-01')
    expect(settings.to).toBe('2024-02-10')
    expect(settings.compare).toBe(true)
    expect(settings.exclude).toBe(true)
    expect(settings.resolution).toBe('low')
  })

  it('treats an invalid resolution as absent instead of storing the default', () => {
    const { read } = renderTimeframeSettings('timeframe=week&resolution=ultra')
    expect(read().settings.resolution).toBeNull()
    // The invalid value is kept in the URL untouched (the page never re-writes
    // the settings just by rendering).
    expect(paramsOf(read().search).get('resolution')).toBe('ultra')
  })

  it('prefers the URL over the cookie when both are present', () => {
    setViewCookie({ timeframe: 'year', compare: true, exclude: false, resolution: 'high' })
    const { read } = renderTimeframeSettings('timeframe=day')
    expect(read().settings.timeframe).toBe('day')
    expect(read().settings.compare).toBe(false)
    expect(read().settings.resolution).toBeNull()
  })
})

describe('useTimeframeSettings cookie fallback and defaults', () => {
  it('restores settings from the cookie on a bare URL and writes them back via replace', async () => {
    setViewCookie({ timeframe: 'year', compare: true, exclude: true, resolution: 'high' })
    const { read } = renderTimeframeSettings('')

    const settings = read().settings
    expect(settings.timeframe).toBe('year')
    expect(settings.compare).toBe(true)
    expect(settings.exclude).toBe(true)
    expect(settings.resolution).toBe('high')

    await waitFor(() => {
      const params = paramsOf(read().search)
      expect(params.get('timeframe')).toBe('year')
      expect(params.get('compare')).toBe('1')
      expect(params.get('exclude_new_stations')).toBe('1')
      expect(params.get('resolution')).toBe('high')
    })
    // The cookie is refreshed so the fallback survives the restore.
    expect(document.cookie).toContain(COOKIE_KEY)
    expect(decodeURIComponent(document.cookie)).toContain('"timeframe":"year"')
  })

  it('falls back to the week defaults with no stored resolution', () => {
    const { read } = renderTimeframeSettings('')
    const settings = read().settings
    expect(settings.timeframe).toBe('week')
    expect(settings.isIndividual).toBe(false)
    expect(settings.from).toBeNull()
    expect(settings.to).toBeNull()
    expect(settings.compare).toBe(false)
    expect(settings.exclude).toBe(false)
    expect(settings.resolution).toBeNull()
    // Nothing is written to a bare URL for a fresh visitor.
    expect(read().search).toBe('')
  })
})

describe('useTimeframeSettings apply (the only write)', () => {
  it('does not write the URL or cookie just by rendering', () => {
    const { read } = renderTimeframeSettings('timeframe=week')
    expect(read().search).toBe('timeframe=week')
    expect(document.cookie).not.toContain('resolution')
  })

  it('commits a fixed timeframe draft in one write', () => {
    const { read } = renderTimeframeSettings('timeframe=week')
    act(() =>
      read().settings.apply({
        timeframe: 'last_30_days',
        from: null,
        to: null,
        compare: true,
        resolution: 'low',
      }),
    )

    const params = paramsOf(read().search)
    expect(params.get('timeframe')).toBe('last_30_days')
    expect(params.get('compare')).toBe('1')
    expect(params.get('resolution')).toBe('low')
    expect(params.get('from')).toBeNull()
    expect(params.get('to')).toBeNull()
    expect(decodeURIComponent(document.cookie)).toContain('"resolution":"low"')
    expect(decodeURIComponent(document.cookie)).toContain('"timeframe":"last_30_days"')
  })

  it('commits an individual range and keeps compare in the cookie for a switch back', () => {
    const { read } = renderTimeframeSettings('timeframe=week&compare=1')
    act(() =>
      read().settings.apply({
        timeframe: 'individual',
        from: '2024-01-01',
        to: '2024-02-10',
        compare: true,
        resolution: 'mid',
      }),
    )

    const settings = read().settings
    expect(settings.timeframe).toBe('individual')
    expect(settings.from).toBe('2024-01-01')
    expect(settings.to).toBe('2024-02-10')
    // The compare box stays disabled but its value survives for the switch back.
    expect(settings.compare).toBe(true)
    const params = paramsOf(read().search)
    expect(params.get('from')).toBe('2024-01-01')
    expect(params.get('to')).toBe('2024-02-10')
    expect(params.get('resolution')).toBe('mid')
  })

  it('omits the resolution param when the draft carries no level', () => {
    const { read } = renderTimeframeSettings('timeframe=week&resolution=high')
    act(() =>
      read().settings.apply({
        timeframe: 'week',
        from: null,
        to: null,
        compare: false,
        resolution: null,
      }),
    )
    expect(paramsOf(read().search).get('resolution')).toBeNull()
  })

  it('keeps the exclude flag when committing a draft', () => {
    const { read } = renderTimeframeSettings('timeframe=week&exclude_new_stations=1')
    act(() =>
      read().settings.apply({
        timeframe: 'year',
        from: null,
        to: null,
        compare: false,
        resolution: 'mid',
      }),
    )
    expect(paramsOf(read().search).get('exclude_new_stations')).toBe('1')
  })

  it('toggles the exclude-new-stations flag immediately (it is not part of Apply)', () => {
    const { read } = renderTimeframeSettings('timeframe=week')
    act(() => read().settings.setExclude(true))
    expect(read().settings.exclude).toBe(true)
    expect(paramsOf(read().search).get('exclude_new_stations')).toBe('1')

    act(() => read().settings.setExclude(false))
    expect(read().settings.exclude).toBe(false)
    expect(paramsOf(read().search).get('exclude_new_stations')).toBeNull()
  })
})

describe('customRangeParams and withCustomRange helpers', () => {
  it('builds from at 00:00 UTC and to at 00:00 UTC of the day after the end', () => {
    const params = customRangeParams('2024-01-01', '2024-03-31')
    expect(params.get('from')).toBe('2024-01-01T00:00:00Z')
    expect(params.get('to')).toBe('2024-04-01T00:00:00Z')
  })

  it('carries the exclusive to across month and year boundaries', () => {
    expect(customRangeParams('2023-12-30', '2023-12-31').get('to')).toBe('2024-01-01T00:00:00Z')
    expect(customRangeParams('2024-02-28', '2024-02-29').get('to')).toBe('2024-03-01T00:00:00Z')
  })

  it('withCustomRange appends the range to a base URL, keeping existing params', () => {
    // URLSearchParams percent-encodes the colons of the timestamps.
    expect(withCustomRange('/graphs?x=1', '2024-01-01', '2024-01-31')).toBe(
      '/graphs?x=1&from=2024-01-01T00%3A00%3A00Z&to=2024-02-01T00%3A00%3A00Z',
    )
    expect(withCustomRange('/graphs', '2024-01-01', '2024-01-31')).toBe(
      '/graphs?from=2024-01-01T00%3A00%3A00Z&to=2024-02-01T00%3A00%3A00Z',
    )
  })
})
