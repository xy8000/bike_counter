import { describe, expect, it } from 'vitest'
import {
  DEFAULT_RESOLUTION,
  isResolutionLevel,
  nativeResolutionNote,
  resolutionGranularity,
  resolutionOptionViews,
  resolutionOptions,
  withResolutionParam,
} from './resolution'

describe('resolutionOptions', () => {
  it('returns the fixed set for a fixed timeframe', () => {
    expect(resolutionOptions('day', null, null).map((option) => option.granularity)).toEqual([
      '15m',
      '30m',
      'hour',
    ])
    expect(resolutionOptions('year', null, null).map((option) => option.granularity)).toEqual([
      'day',
      'week',
      'month',
    ])
  })

  it('falls back to the week set for an incomplete individual range', () => {
    const options = resolutionOptions('individual', null, '2024-01-05')
    expect(options.map((option) => option.level)).toEqual(['high', 'mid', 'low'])
    expect(options).toEqual(resolutionOptions('week', null, null))
  })

  it('picks the day set for a 1–2 day individual range', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-01-02').map((o) => o.granularity),
    ).toEqual(['15m', '30m', 'hour'])
  })

  it('uses the multi-year set beyond 366 days', () => {
    expect(
      resolutionOptions('individual', '2020-01-01', '2024-12-31').map((o) => o.granularity),
    ).toEqual(['week', 'month', 'quarter'])
  })
})

describe('resolutionGranularity', () => {
  it('returns the granularity of the requested level', () => {
    expect(resolutionGranularity('high', 'week', null, null)).toBe('30m')
    expect(resolutionGranularity('low', 'year', null, null)).toBe('month')
    expect(resolutionGranularity('high', 'individual', null, null)).toBe('30m')
  })
})

describe('isResolutionLevel', () => {
  it('accepts the three levels and rejects everything else', () => {
    expect(isResolutionLevel('high')).toBe(true)
    expect(isResolutionLevel('mid')).toBe(true)
    expect(isResolutionLevel('low')).toBe(true)
    expect(isResolutionLevel('ultra')).toBe(false)
    expect(isResolutionLevel('')).toBe(false)
    expect(isResolutionLevel(null)).toBe(false)
    expect(isResolutionLevel(undefined)).toBe(false)
  })
})

describe('withResolutionParam', () => {
  it('appends the resolution param with the correct separator', () => {
    expect(withResolutionParam('https://x/graphs_day', '30m')).toBe(
      'https://x/graphs_day?resolution=30m',
    )
    expect(withResolutionParam('https://x/graphs_year?a=1', 'day')).toBe(
      'https://x/graphs_year?a=1&resolution=day',
    )
  })
})

describe('DEFAULT_RESOLUTION', () => {
  it('is the middle level', () => {
    expect(DEFAULT_RESOLUTION).toBe('mid')
  })
})

describe('resolutionOptions fixed sets', () => {
  it('returns the week set for the week timeframe', () => {
    expect(resolutionOptions('week', null, null).map((o) => o.granularity)).toEqual([
      '30m',
      'hour',
      'day',
    ])
  })

  it('returns the 30-day set for the last_30_days timeframe', () => {
    expect(resolutionOptions('last_30_days', null, null).map((o) => o.granularity)).toEqual([
      'hour',
      'day',
      'week',
    ])
  })

  it('returns the year set for the year timeframe', () => {
    expect(resolutionOptions('year', null, null).map((o) => o.granularity)).toEqual([
      'day',
      'week',
      'month',
    ])
  })
})

describe('resolutionOptions individual spans', () => {
  it('picks the week set for a 3–7 day range', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-01-07').map((o) => o.granularity),
    ).toEqual(['30m', 'hour', 'day'])
  })

  it('picks the 30-day set for an 8–45 day range', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-02-14').map((o) => o.granularity),
    ).toEqual(['hour', 'day', 'week'])
  })

  it('picks the year set for a 46–366 day range (incl. leap years)', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-12-31').map((o) => o.granularity),
    ).toEqual(['day', 'week', 'month'])
  })

  it('falls back to the week set when only one bound is present', () => {
    expect(resolutionOptions('individual', '2024-01-01', null)).toEqual(
      resolutionOptions('week', null, null),
    )
  })
})

describe('resolutionGranularity across selections', () => {
  it('derives the granularity for an individual range', () => {
    expect(resolutionGranularity('low', 'individual', '2020-01-01', '2024-12-31')).toBe('quarter')
    expect(resolutionGranularity('mid', 'individual', '2024-01-01', '2024-01-02')).toBe('30m')
  })

  it('derives the granularity for every fixed timeframe', () => {
    expect(resolutionGranularity('high', 'day', null, null)).toBe('15m')
    expect(resolutionGranularity('mid', 'last_30_days', null, null)).toBe('day')
    expect(resolutionGranularity('low', 'week', null, null)).toBe('day')
  })

  it('defaults to the middle option for an unknown level', () => {
    expect(resolutionGranularity('ultra' as never, 'individual', '2024-01-01', '2024-12-31')).toBe(
      'week',
    )
  })
})

describe('resolutionOptionViews', () => {
  it('disables the levels finer than the source but keeps them visible', () => {
    const views = resolutionOptionViews('week', null, null, 86_400)
    // The three levels are still offered (never hidden) ...
    expect(views.map((view) => view.label)).toEqual(['30 Min', 'Hour', 'Day'])
    // ... but only the level the source can produce stays selectable.
    expect(views.map((view) => view.disabled)).toEqual([true, true, false])
  })

  it('disables only the sub-native levels for an hourly source', () => {
    const views = resolutionOptionViews('week', null, null, 3600)
    expect(views.map((view) => view.disabled)).toEqual([true, false, false])
  })

  it('disables nothing when the native resolution is unknown', () => {
    for (const native of [null, undefined]) {
      const views = resolutionOptionViews('year', null, null, native)
      expect(views.every((view) => !view.disabled)).toBe(true)
    }
  })
})

describe('nativeResolutionNote', () => {
  it('describes the source granularity in readable words', () => {
    expect(nativeResolutionNote(86_400)).toBe(
      'This source provides daily values, so finer resolutions are unavailable.',
    )
    expect(nativeResolutionNote(3600)).toBe(
      'This source provides hourly values, so finer resolutions are unavailable.',
    )
  })

  it('is null when every level is available', () => {
    expect(nativeResolutionNote(null)).toBeNull()
    expect(nativeResolutionNote(300)).toBeNull()
  })
})
