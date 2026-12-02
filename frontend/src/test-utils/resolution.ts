/// Test fixture for the page shell's resolution capabilities. Mirrors what the
/// backend serves (`resolutionCapabilities` in `dto.rs`): the domain's
/// period -> slot table with availability filtered by the native width.
import type { FixedTimeframe, ResolutionCapabilities } from '../features/stationDetail/types'

const PERIOD_TOKENS: Record<FixedTimeframe, [string, string, string]> = {
  day: ['15m', '30m', 'hour'],
  week: ['30m', 'hour', 'day'],
  last_30_days: ['hour', 'day', 'week'],
  year: ['day', 'week', 'month'],
}

const LEVELS = ['high', 'mid', 'low'] as const

const TOKEN_SECONDS: Record<string, number> = {
  '15m': 15 * 60,
  '30m': 30 * 60,
  hour: 60 * 60,
  day: 24 * 60 * 60,
  week: 7 * 24 * 60 * 60,
  month: 28 * 24 * 60 * 60,
  quarter: 90 * 24 * 60 * 60,
}

/// The capability payload for a source whose native bucket width is
/// `nativeSeconds` (`null` = unknown, so every slot is available).
export function resolutionCapabilities(
  nativeSeconds: number | null = null,
): ResolutionCapabilities {
  const result: ResolutionCapabilities = {}
  for (const [timeframe, tokens] of Object.entries(PERIOD_TOKENS)) {
    result[timeframe as FixedTimeframe] = tokens.map((token, index) => ({
      level: LEVELS[index],
      token,
      available: nativeSeconds === null || TOKEN_SECONDS[token] >= nativeSeconds,
    }))
  }
  return result
}

/// Every slot available: a quarter-hour source (or an unknown width).
export const ALL_RESOLUTIONS = resolutionCapabilities()
