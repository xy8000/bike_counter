/// The Bike-Trends resolution changer: three levels (`high` / `mid` / `low`)
/// that map to a concrete bucket size per period. Which levels a period offers
/// and which of those the source can serve come from the server's capability
/// payload (`page.resolutions`), generated from the domain's period table, so
/// the browser never re-encodes that rule. The level is what the user picks and
/// what is persisted; the concrete granularity (the backend `resolution` query
/// token) is what the API serves.
import type {
  FixedTimeframe,
  ResolutionCapabilities,
  ResolutionLevelKey,
  ResolutionSlot,
  Timeframe,
} from './types'
import {
  clampGranularity,
  dateFromInput,
  isFinerThanNative,
  nativeResolutionHint,
  type GranularityKey,
} from './timeframes'

/// The three resolution levels offered by the settings dialog.
export type ResolutionLevel = ResolutionLevelKey

/// Default level used to seed a draft only when the source offers no slot at
/// all (never persisted as an implicit default).
export const DEFAULT_RESOLUTION: ResolutionLevel = 'mid'

/// The canonical display order of the three levels.
export const RESOLUTION_LEVELS: ResolutionLevel[] = ['high', 'mid', 'low']

/// The display label of a concrete bucket token. The label belongs to the
/// token, not to the period slot: `30m` is "30 Min" wherever it appears.
const TOKEN_LABELS: Record<GranularityKey, string> = {
  '15m': '15 Min',
  '30m': '30 Min',
  hour: 'Hour',
  day: 'Day',
  week: 'Week',
  month: 'Month',
  quarter: 'Quarter',
}

function isGranularityKey(value: string): value is GranularityKey {
  return value in TOKEN_LABELS
}

/// One selectable resolution: its level plus the concrete bucket size (the
/// label shown on the button and the `resolution` query token sent to the API).
export interface ResolutionOption {
  level: ResolutionLevel
  label: string
  granularity: GranularityKey
}

/// One selectable resolution plus whether the source can actually deliver it.
/// Unavailable levels stay visible (the user should see what exists) but are
/// disabled, so the control never offers precision the data lacks.
export interface ResolutionOptionView extends ResolutionOption {
  disabled: boolean
}

/// Inclusive day count of a `YYYY-MM-DD` range (the frontend's span semantics:
/// from 00:00 of `from` to 00:00 of the day after `to`).
function rangeDays(from: string, to: string): number {
  const start = dateFromInput(from).getTime()
  const endExclusive = dateFromInput(to).getTime() + 86_400_000
  return Math.floor((endExclusive - start) / 86_400_000)
}

/// The fixed period whose resolution set an individual range uses, by span.
/// Beyond a year the `Day` slot is dropped, which is a display choice the server
/// does not need to know (it only validates the token against the source width).
function individualPeriod(from: string | null, to: string | null): FixedTimeframe {
  if (!from || !to) return 'week'
  const days = rangeDays(from, to)
  if (days <= 2) return 'day'
  if (days <= 7) return 'week'
  if (days <= 45) return 'last_30_days'
  return 'year'
}

/// Compatibility fallback for a page shell cached before the `resolutions`
/// capability field existed (or an older backend during a rolling deploy): the
/// period table with every slot available, which reproduces the pre-#89 UI and
/// leaves the backend's clamp in charge. A shell that *has* the field always
/// wins, including an explicitly empty map.
const LEGACY_PERIOD_TOKENS: Record<FixedTimeframe, string[]> = {
  day: ['15m', '30m', 'hour'],
  week: ['30m', 'hour', 'day'],
  last_30_days: ['hour', 'day', 'week'],
  year: ['day', 'week', 'month'],
}

/// The multi-year range's slots: the year set with `Day` dropped and `Quarter`
/// taking the low slot.
const MULTI_YEAR_TOKENS: GranularityKey[] = ['week', 'month', 'quarter']

/// Availability of a token, looked up across the capability payload. The
/// server computes availability from the native width once; a token always has
/// the same availability regardless of the period it is shown on.
function tokenAvailable(
  capabilities: ResolutionCapabilities | null | undefined,
  token: GranularityKey,
): boolean {
  for (const slots of Object.values(capabilities ?? {})) {
    for (const slot of slots ?? []) {
      if (slot.token === token) return slot.available
    }
  }
  return true
}

/// The slots to show for the selection, in the payload's `high`/`mid`/`low`
/// order. An individual range maps to the fixed period of its span (or the
/// multi-year set); an incomplete range falls back to the week set.
function slotsFor(
  timeframe: Timeframe,
  from: string | null,
  to: string | null,
  capabilities: ResolutionCapabilities | null | undefined,
): ResolutionSlot[] {
  const slotsForPeriod = (period: FixedTimeframe): ResolutionSlot[] => {
    const slots = capabilities?.[period]
    if (slots) return slots
    if (capabilities !== null && capabilities !== undefined) return []
    return LEGACY_PERIOD_TOKENS[period].map((token, index) => ({
      level: RESOLUTION_LEVELS[index],
      token,
      available: true,
    }))
  }
  if (timeframe !== 'individual') return slotsForPeriod(timeframe)
  if (from && to && rangeDays(from, to) > 366) {
    return MULTI_YEAR_TOKENS.map((token, index) => ({
      level: RESOLUTION_LEVELS[index],
      token,
      available: tokenAvailable(capabilities, token),
    }))
  }
  return slotsForPeriod(individualPeriod(from, to))
}

/// The three resolution options to show for the current selection.
export function resolutionOptions(
  timeframe: Timeframe,
  from: string | null,
  to: string | null,
  capabilities: ResolutionCapabilities | null | undefined,
): ResolutionOption[] {
  return slotsFor(timeframe, from, to, capabilities).flatMap((slot) => {
    if (!isGranularityKey(slot.token)) return []
    return [{ level: slot.level, label: TOKEN_LABELS[slot.token], granularity: slot.token }]
  })
}

/// The resolution options annotated with availability for the source(s) the
/// page shell reported.
export function resolutionOptionViews(
  timeframe: Timeframe,
  from: string | null,
  to: string | null,
  capabilities: ResolutionCapabilities | null | undefined,
): ResolutionOptionView[] {
  return slotsFor(timeframe, from, to, capabilities).flatMap((slot) => {
    if (!isGranularityKey(slot.token)) return []
    return [
      {
        level: slot.level,
        label: TOKEN_LABELS[slot.token],
        granularity: slot.token,
        disabled: !slot.available,
      },
    ]
  })
}

/// Whether a fixed period has at least one slot the source can serve. A period
/// with none is offered disabled: choosing it could only produce an impossible
/// pair.
export function periodHasAvailableResolution(
  timeframe: FixedTimeframe,
  capabilities: ResolutionCapabilities | null | undefined,
): boolean {
  return (capabilities?.[timeframe] ?? []).some((slot) => slot.available)
}

/// The reason a fixed period is disabled, shown in its `title`.
export function periodUnavailableReason(label: string): string {
  return `No resolution is available for ${label}: this source only provides values coarser than every option.`
}

/// The derived selection of a period: the finest available level, the
/// granularity to request, and whether an explicitly persisted level is valid.
export interface EffectiveResolution {
  /// The level to request (the stored level, or the derived finest available
  /// one when nothing was persisted). `null` when the period has no slot.
  level: ResolutionLevel | null
  /// The token to append to the graphs link; `null` when nothing may be
  /// fetched (an explicitly stored level the source cannot serve).
  granularity: GranularityKey | null
  /// `false` only for an explicitly stored level that this period/source
  /// cannot serve: an impossible pair that must render nothing.
  valid: boolean
  views: ResolutionOptionView[]
}

/// Resolves the persisted level against the period's capability payload.
///
/// - Nothing persisted: derive the finest available level (the implicit default
///   is not a stored pair and must not blank the first view).
/// - Persisted and available: keep it.
/// - Persisted and unavailable: `valid: false`; the caller must not fetch and
///   the cards render the "not available" notice. The dialog seeds its draft
///   with the finest available level instead.
export function effectiveResolution(
  stored: ResolutionLevel | null,
  timeframe: Timeframe,
  from: string | null,
  to: string | null,
  capabilities: ResolutionCapabilities | null | undefined,
): EffectiveResolution {
  const views = resolutionOptionViews(timeframe, from, to, capabilities)
  const available = views.filter((view) => !view.disabled)
  if (!stored) {
    const finest = available[0] ?? null
    return {
      level: finest?.level ?? null,
      granularity: finest?.granularity ?? null,
      valid: finest !== null,
      views,
    }
  }
  const match = views.find((view) => view.level === stored)
  if (match && !match.disabled) {
    return { level: stored, granularity: match.granularity, valid: true, views }
  }
  return { level: stored, granularity: null, valid: false, views }
}

/// The level a draft should carry after a period/range change: keep `current`
/// when the new selection still offers it, otherwise the finest available one
/// (or `null` when nothing is available).
export function reconcileLevel(
  current: ResolutionLevel | null,
  views: ResolutionOptionView[],
): ResolutionLevel | null {
  if (current) {
    const match = views.find((view) => view.level === current)
    if (match && !match.disabled) return current
  }
  return views.find((view) => !view.disabled)?.level ?? null
}

/// The readable note shown with the resolution options when the source cannot
/// deliver the finest level(s), e.g. "This source provides daily values, so
/// finer resolutions are unavailable." `null` when every level is available.
export function nativeResolutionNote(
  nativeResolutionSeconds: number | null | undefined,
): string | null {
  if (!isFinerThanNative('15m', nativeResolutionSeconds)) return null
  const coarsest = clampGranularity('15m', nativeResolutionSeconds)
  return `This ${nativeResolutionHint(coarsest)}, so finer resolutions are unavailable.`
}

/// Type guard for the persisted/URL resolution level.
export function isResolutionLevel(level: string | null | undefined): level is ResolutionLevel {
  return level === 'high' || level === 'mid' || level === 'low'
}

/// Appends the `resolution` granularity token to a graphs HATEOAS link (which
/// already carries `as_of` / bounds / the individual range).
export function withResolutionParam(url: string, granularity: GranularityKey): string {
  const separator = url.includes('?') ? '&' : '?'
  return `${url}${separator}resolution=${granularity}`
}
