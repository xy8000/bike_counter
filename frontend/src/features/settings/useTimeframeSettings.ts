import { useCallback, useEffect, useMemo } from 'react'

import { getCookie, setCookie } from '../../lib/cookies'
import { isResolutionLevel, type ResolutionLevel } from '../stationDetail/resolution'
import { dateToInput } from '../stationDetail/timeframes'
import type { Timeframe } from '../stationDetail/types'

/// Cookie key for the last-used timeframe/compare/range settings. The URL is
/// the source of truth (sharing restores the exact view); the cookie re-populates
/// a bare URL so the settings are not lost when navigating back.
const COOKIE_KEY = 'bike-counter.trends.view'
const COOKIE_MAX_AGE = 60 * 60 * 24 * 365 // 1 year

const VALID_TIMEFRAMES = new Set<Timeframe>(['day', 'week', 'last_30_days', 'year', 'individual'])

/// The persisted shape stored in the URL and the cookie. `from`/`to` are the
/// user-selected dates (`YYYY-MM-DD`) and only apply to the `individual`
/// timeframe. `compare` is kept even while `individual` is active, so switching
/// back to a fixed interval restores the exact previous value.
///
/// `resolution` is only present when the user explicitly picked a level: an
/// absent level is the implicit default, which is derived from the period's
/// capability payload instead of being treated as a stored pair.
export interface PersistedTimeframeSettings {
  timeframe: Timeframe
  from?: string
  to?: string
  compare: boolean
  /// The Bike-Trends "exclude new stations" flag. Presence of `exclude_new_stations=1`
  /// in the URL means on, so a shared link restores the same filter.
  exclude: boolean
  resolution?: ResolutionLevel
}

/// The draft the settings dialog edits and hands to `apply`. It is never
/// persisted on a click: only Apply commits it. `resolution` is `null` only for
/// a period/range the source cannot serve at all (Apply stays disabled).
export interface TimeframeSettingsDraft {
  timeframe: Timeframe
  from: string | null
  to: string | null
  compare: boolean
  resolution: ResolutionLevel | null
}

/// The value consumed by the shared settings dialog and the page header label.
/// The setters are not exposed: the dialog owns a draft and commits it through
/// `apply`, which is the only writer of the URL/cookie for the pair.
export interface TimeframeSettingsValue {
  timeframe: Timeframe
  from: string | null
  to: string | null
  compare: boolean
  exclude: boolean
  /// The explicitly persisted level, or `null` when nothing was stored (the
  /// caller derives the finest available level for the period).
  resolution: ResolutionLevel | null
  isIndividual: boolean
  apply: (draft: TimeframeSettingsDraft) => void
  setExclude: (exclude: boolean) => void
}

/// Reads the settings from the URL query params; `null` when no `timeframe`
/// param is present (a bare URL). An invalid/absent `resolution` is `null`
/// (implicit), never a normalised default, so it cannot masquerade as stored.
function parseUrl(searchParams: URLSearchParams): PersistedTimeframeSettings | null {
  const raw = searchParams.get('timeframe')
  if (!raw || !VALID_TIMEFRAMES.has(raw as Timeframe)) return null
  const from = searchParams.get('from') ?? undefined
  const to = searchParams.get('to') ?? undefined
  const resolution = searchParams.get('resolution')
  return {
    timeframe: raw as Timeframe,
    from,
    to,
    compare: searchParams.get('compare') === '1',
    exclude: searchParams.get('exclude_new_stations') === '1',
    ...(isResolutionLevel(resolution) ? { resolution } : {}),
  }
}

/// Reads the settings from the cookie; `null` when absent or malformed.
function readCookie(): PersistedTimeframeSettings | null {
  const raw = getCookie(COOKIE_KEY)
  if (!raw) return null
  try {
    const parsed = JSON.parse(raw) as Partial<PersistedTimeframeSettings>
    if (parsed.timeframe && VALID_TIMEFRAMES.has(parsed.timeframe)) {
      return {
        timeframe: parsed.timeframe,
        from: parsed.from,
        to: parsed.to,
        compare: parsed.compare === true,
        exclude: parsed.exclude === true,
        ...(isResolutionLevel(parsed.resolution) ? { resolution: parsed.resolution } : {}),
      }
    }
  } catch {
    // Malformed cookie: ignore.
  }
  return null
}

/// Writes the settings into `params` (setting/removing the individual range and
/// the compare flag) without touching any other query params.
function applyToParams(params: URLSearchParams, settings: PersistedTimeframeSettings): void {
  params.set('timeframe', settings.timeframe)
  if (settings.timeframe === 'individual' && settings.from && settings.to) {
    params.set('from', settings.from)
    params.set('to', settings.to)
  } else {
    params.delete('from')
    params.delete('to')
  }
  if (settings.compare) {
    params.set('compare', '1')
  } else {
    params.delete('compare')
  }
  if (settings.exclude) {
    params.set('exclude_new_stations', '1')
  } else {
    params.delete('exclude_new_stations')
  }
  if (settings.resolution) {
    params.set('resolution', settings.resolution)
  } else {
    params.delete('resolution')
  }
}

/// Defaults for a bare URL with no cookie: the week timeframe, compare off and
/// no stored resolution (the caller derives the finest available level).
const DEFAULTS: PersistedTimeframeSettings = {
  timeframe: 'week',
  compare: false,
  exclude: false,
}

/// Default individual range when the user first picks it: the last 90 days.
export function defaultIndividualRange(): { from: string; to: string } {
  const to = new Date()
  const from = new Date(to.getFullYear(), to.getMonth(), to.getDate() - 90)
  return { from: dateToInput(from), to: dateToInput(to) }
}

/// Shared timeframe/range/compare/resolution settings, persisted in the URL
/// (primary) and a cookie (fallback). Each page owns one instance bound to its
/// own URL, so the detail and summary pages keep independent, shareable views.
export function useTimeframeSettings(
  searchParams: URLSearchParams,
  setSearchParams: (params: URLSearchParams, options?: { replace?: boolean }) => void,
): TimeframeSettingsValue {
  const urlSettings = useMemo(() => parseUrl(searchParams), [searchParams])

  // A bare URL (no `timeframe` param) is re-populated from the cookie so the
  // settings are restored AND appear in the URL for sharing again. Re-runs
  // whenever the URL loses its `timeframe` param (e.g. an in-app navigation to
  // a new station). A fresh visitor (no cookie) is left on the defaults
  // implicitly — writing them into the URL here would change the route's
  // `location.key` and break the detail page's "Back to map" history heuristic.
  const urlHasTimeframe = searchParams.has('timeframe')
  useEffect(() => {
    if (urlHasTimeframe) return
    const restored = readCookie()
    if (!restored) return
    const params = new URLSearchParams(searchParams)
    applyToParams(params, restored)
    if (params.toString() !== searchParams.toString()) {
      setSearchParams(params, { replace: true })
    }
    setCookie(COOKIE_KEY, JSON.stringify(restored), COOKIE_MAX_AGE)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [urlHasTimeframe])

  // The effective settings: URL first, then the cookie fallback, then defaults.
  const effective: PersistedTimeframeSettings = urlSettings ?? readCookie() ?? DEFAULTS
  const isIndividual = effective.timeframe === 'individual'

  // The single write path of the period/resolution pair: commits the dialog's
  // draft to the URL and the cookie in one step. The graphs link is derived
  // from the URL, so this is also the only point that triggers a refetch.
  const apply = useCallback(
    (draft: TimeframeSettingsDraft) => {
      const next: PersistedTimeframeSettings = {
        timeframe: draft.timeframe,
        ...(draft.timeframe === 'individual' && draft.from && draft.to
          ? { from: draft.from, to: draft.to }
          : {}),
        compare: draft.compare,
        exclude: effective.exclude,
        ...(draft.resolution ? { resolution: draft.resolution } : {}),
      }
      const params = new URLSearchParams(searchParams)
      applyToParams(params, next)
      setSearchParams(params, { replace: true })
      setCookie(COOKIE_KEY, JSON.stringify(next), COOKIE_MAX_AGE)
    },
    [effective.exclude, searchParams, setSearchParams],
  )

  // The exclude flag is app-global (header + cards + localStorage) and is not
  // part of the timeframe/resolution pair, so it keeps applying immediately.
  const setExclude = useCallback(
    (exclude: boolean) => {
      const next: PersistedTimeframeSettings = { ...effective, exclude }
      const params = new URLSearchParams(searchParams)
      applyToParams(params, next)
      setSearchParams(params, { replace: true })
      setCookie(COOKIE_KEY, JSON.stringify(next), COOKIE_MAX_AGE)
    },
    [effective, searchParams, setSearchParams],
  )

  return {
    timeframe: effective.timeframe,
    from: isIndividual ? (effective.from ?? null) : null,
    to: isIndividual ? (effective.to ?? null) : null,
    compare: effective.compare,
    exclude: effective.exclude,
    resolution: effective.resolution ?? null,
    isIndividual,
    apply,
    setExclude,
  }
}

/// The API query values for a custom from/to range: `from` at 00:00 UTC of the
/// start date and `to` at 00:00 UTC of the day AFTER the end date (an exclusive
/// upper bound, so the whole last day is included and the span equals the
/// selected day count — matching the backend granularity thresholds).
export function customRangeParams(from: string, to: string): URLSearchParams {
  const params = new URLSearchParams()
  params.set('from', `${from}T00:00:00Z`)
  const [year, month, day] = to.split('-').map(Number)
  const next = new Date(year, (month ?? 1) - 1, (day ?? 1) + 1)
  params.set('to', `${dateToInput(next)}T00:00:00Z`)
  return params
}

/// Appends the custom from/to range to a base graph URL (the `graphs_day` link
/// of the page shell serves as the base for the `individual` timeframe).
export function withCustomRange(baseUrl: string, from: string, to: string): string {
  const separator = baseUrl.includes('?') ? '&' : '?'
  return `${baseUrl}${separator}${customRangeParams(from, to).toString()}`
}
