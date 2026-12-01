import { describe, expect, it } from 'vitest'
import {
  DEFAULT_RESOLUTION,
  effectiveResolution,
  isResolutionLevel,
  nativeResolutionNote,
  periodHasAvailableResolution,
  reconcileLevel,
  resolutionOptionViews,
  resolutionOptions,
  withResolutionParam,
} from './resolution'
import type { FixedTimeframe, ResolutionCapabilities } from './types'

/// The period table as the backend serves it (mirrors the domain table, but the
/// production frontend never encodes it: it reads the capability payload).
const PERIOD_TOKENS: Record<FixedTimeframe, [string, string, string]> = {
  day: ['15m', '30m', 'hour'],
  week: ['30m', 'hour', 'day'],
  last_30_days: ['hour', 'day', 'week'],
  year: ['day', 'week', 'month'],
}

const LEVELS = ['high', 'mid', 'low'] as const

function width(token: string): number {
  const seconds: Record<string, number> = {
    '15m': 900,
    '30m': 1800,
    hour: 3600,
    day: 86_400,
    week: 7 * 86_400,
    month: 28 * 86_400,
    quarter: 90 * 86_400,
  }
  return seconds[token]
}

/// Builds the shell capability payload for a native width (`null` = unknown, so
/// every slot is available).
function capabilities(native: number | null = null): ResolutionCapabilities {
  const result: ResolutionCapabilities = {}
  for (const [timeframe, tokens] of Object.entries(PERIOD_TOKENS)) {
    result[timeframe as FixedTimeframe] = tokens.map((token, index) => ({
      level: LEVELS[index],
      token,
      available: native === null || width(token) >= native,
    }))
  }
  return result
}

const CAPS = capabilities()

describe('resolutionOptions', () => {
  it('renders the period slots from the capability payload', () => {
    expect(resolutionOptions('day', null, null, CAPS).map((option) => option.granularity)).toEqual([
      '15m',
      '30m',
      'hour',
    ])
    expect(resolutionOptions('year', null, null, CAPS).map((option) => option.granularity)).toEqual(
      ['day', 'week', 'month'],
    )
  })

  it('derives the labels from the token', () => {
    expect(resolutionOptions('week', null, null, CAPS).map((option) => option.label)).toEqual([
      '30 Min',
      'Hour',
      'Day',
    ])
  })

  it('falls back to the legacy table only when the field is absent', () => {
    // A shell cached before the capability field (a rolling deploy) keeps the
    // pre-#89 UI: the table with every slot available.
    expect(resolutionOptions('week', null, null, null).map((o) => o.granularity)).toEqual([
      '30m',
      'hour',
      'day',
    ])
    // An explicitly empty payload is *not* the legacy case: nothing is offered.
    expect(resolutionOptions('week', null, null, {})).toEqual([])
  })

  it('falls back to the week set for an incomplete individual range', () => {
    const options = resolutionOptions('individual', null, '2024-01-05', CAPS)
    expect(options.map((option) => option.level)).toEqual(['high', 'mid', 'low'])
    expect(options).toEqual(resolutionOptions('week', null, null, CAPS))
  })

  it('picks the day set for a 1–2 day individual range', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-01-02', CAPS).map((o) => o.granularity),
    ).toEqual(['15m', '30m', 'hour'])
  })

  it('uses the multi-year set beyond 366 days', () => {
    expect(
      resolutionOptions('individual', '2020-01-01', '2024-12-31', CAPS).map((o) => o.granularity),
    ).toEqual(['week', 'month', 'quarter'])
  })
})

describe('resolutionOptions fixed sets', () => {
  it('returns the week set for the week timeframe', () => {
    expect(resolutionOptions('week', null, null, CAPS).map((o) => o.granularity)).toEqual([
      '30m',
      'hour',
      'day',
    ])
  })

  it('returns the 30-day set for the last_30_days timeframe', () => {
    expect(resolutionOptions('last_30_days', null, null, CAPS).map((o) => o.granularity)).toEqual([
      'hour',
      'day',
      'week',
    ])
  })

  it('returns the year set for the year timeframe', () => {
    expect(resolutionOptions('year', null, null, CAPS).map((o) => o.granularity)).toEqual([
      'day',
      'week',
      'month',
    ])
  })
})

describe('resolutionOptions individual spans', () => {
  it('picks the week set for a 3–7 day range', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-01-07', CAPS).map((o) => o.granularity),
    ).toEqual(['30m', 'hour', 'day'])
  })

  it('picks the 30-day set for an 8–45 day range', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-02-14', CAPS).map((o) => o.granularity),
    ).toEqual(['hour', 'day', 'week'])
  })

  it('picks the year set for a 46–366 day range (incl. leap years)', () => {
    expect(
      resolutionOptions('individual', '2024-01-01', '2024-12-31', CAPS).map((o) => o.granularity),
    ).toEqual(['day', 'week', 'month'])
  })

  it('falls back to the week set when only one bound is present', () => {
    expect(resolutionOptions('individual', '2024-01-01', null, CAPS)).toEqual(
      resolutionOptions('week', null, null, CAPS),
    )
  })
})

describe('effectiveResolution', () => {
  it('derives the finest available level when nothing is stored', () => {
    // Daily source, week set: the finest available slot is `day` (low).
    const effective = effectiveResolution(null, 'week', null, null, capabilities(86_400))
    expect(effective.level).toBe('low')
    expect(effective.granularity).toBe('day')
    expect(effective.valid).toBe(true)
  })

  it('keeps a stored level the period/source can serve', () => {
    const effective = effectiveResolution('low', 'week', null, null, capabilities(86_400))
    expect(effective.level).toBe('low')
    expect(effective.granularity).toBe('day')
    expect(effective.valid).toBe(true)
  })

  it('reports an explicitly stored impossible pair as invalid and requests nothing', () => {
    const effective = effectiveResolution('high', 'week', null, null, capabilities(86_400))
    expect(effective.level).toBe('high')
    expect(effective.granularity).toBeNull()
    expect(effective.valid).toBe(false)
  })

  it('is invalid when the period has no available slot at all', () => {
    // Monthly source: the day period offers 15m/30m/hour, all finer.
    const caps = capabilities(28 * 86_400)
    expect(periodHasAvailableResolution('day', caps)).toBe(false)
    const effective = effectiveResolution(null, 'day', null, null, caps)
    expect(effective.valid).toBe(false)
    expect(effective.level).toBeNull()
    expect(effective.granularity).toBeNull()
  })
})

describe('reconcileLevel', () => {
  it('keeps a level the new period still offers', () => {
    const views = resolutionOptionViews('week', null, null, CAPS)
    expect(reconcileLevel('mid', views)).toBe('mid')
  })

  it('selects the finest available level when the current one is gone', () => {
    const views = resolutionOptionViews('last_30_days', null, null, capabilities(86_400))
    // The stored high (hour) is disabled on a daily source; the finest available
    // slot of the 30-day set is its mid level (day).
    expect(reconcileLevel('high', views)).toBe('mid')
  })

  it('returns null when nothing is available', () => {
    const views = resolutionOptionViews('day', null, null, capabilities(28 * 86_400))
    expect(reconcileLevel('mid', views)).toBeNull()
  })
})

describe('resolutionOptionViews', () => {
  it('disables the levels finer than the source but keeps them visible', () => {
    const views = resolutionOptionViews('week', null, null, capabilities(86_400))
    // The three levels are still offered (never hidden) ...
    expect(views.map((view) => view.label)).toEqual(['30 Min', 'Hour', 'Day'])
    // ... but only the level the source can produce stays selectable.
    expect(views.map((view) => view.disabled)).toEqual([true, true, false])
  })

  it('disables only the sub-native levels for an hourly source', () => {
    const views = resolutionOptionViews('week', null, null, capabilities(3600))
    expect(views.map((view) => view.disabled)).toEqual([true, false, false])
  })

  it('disables nothing when the native resolution is unknown', () => {
    for (const native of [null]) {
      const views = resolutionOptionViews('year', null, null, capabilities(native))
      expect(views.every((view) => !view.disabled)).toBe(true)
    }
  })

  it('looks up multi-year slot availability by token', () => {
    // A monthly source cannot serve week buckets, so the multi-year high slot is
    // disabled while month/quarter stay available.
    const views = resolutionOptionViews(
      'individual',
      '2020-01-01',
      '2024-12-31',
      capabilities(28 * 86_400),
    )
    expect(views.map((view) => view.granularity)).toEqual(['week', 'month', 'quarter'])
    expect(views.map((view) => view.disabled)).toEqual([true, false, false])
  })
})

describe('periodHasAvailableResolution', () => {
  it('is true when at least one slot is available', () => {
    expect(periodHasAvailableResolution('week', capabilities(86_400))).toBe(true)
  })

  it('is false when every slot is finer than the source', () => {
    expect(periodHasAvailableResolution('day', capabilities(28 * 86_400))).toBe(false)
  })

  it('is false without a payload', () => {
    expect(periodHasAvailableResolution('day', null)).toBe(false)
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
  it('is the middle level, used only to seed a draft', () => {
    expect(DEFAULT_RESOLUTION).toBe('mid')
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
