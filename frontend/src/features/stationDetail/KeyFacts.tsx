import { formatFullDate, formatNumber, LOCALE } from '../../lib/format'
import type { HourTotal, TimeBucket, WeekdayTotal } from './types'

/// The slice of the graph card the key facts are derived from (both the detail
/// `PeriodGraphs` and the summary `SummaryPeriodGraphs` expose these fields).
export interface KeyFactsInput {
  current: TimeBucket[]
  hourly: HourTotal[]
  weekday_radar: WeekdayTotal[]
}

/// One key-fact box: a label, a large value, an optional unit and an optional
/// detail line (e.g. the bike count behind the busiest day/hour/weekday).
export interface KeyFact {
  key: string
  label: string
  value: string
  unit?: string
  detail?: string
}

/// The browser-local calendar-day key of a bucket's ISO-8601 start, matching how
/// the charts align buckets to local time.
function localDayKey(iso: string): string {
  const date = new Date(iso)
  return `${date.getFullYear()}-${date.getMonth()}-${date.getDate()}`
}

/// Rebuilds a browser-local `Date` from a `localDayKey`.
function dateFromDayKey(key: string): Date {
  const [year, month, day] = key.split('-').map(Number)
  return new Date(year, month, day)
}

/// The busiest calendar day of the current period: buckets are summed into
/// browser-local days and the day with the highest total wins. This is exact
/// for daily-or-finer buckets (5-min / hour / day); for coarser custom ranges
/// (week / month / quarter buckets) each bucket is attributed to its start day,
/// which is the most meaningful single day the data can express.
function busiestDay(current: TimeBucket[]): { date: Date; total: number } | null {
  const byDay = new Map<string, number>()
  for (const bucket of current) {
    const key = localDayKey(bucket.start)
    byDay.set(key, (byDay.get(key) ?? 0) + bucket.total)
  }
  let bestKey: string | null = null
  let bestTotal = 0
  for (const [key, total] of byDay) {
    if (bestKey === null || total > bestTotal) {
      bestKey = key
      bestTotal = total
    }
  }
  return bestKey === null ? null : { date: dateFromDayKey(bestKey), total: bestTotal }
}

/// The peak hour-of-day total (`null` when there is no traffic at all).
function busiestHour(hourly: HourTotal[]): { hour: number; total: number } | null {
  const peak = hourly.reduce<HourTotal | null>(
    (best, entry) => (best === null || entry.total > best.total ? entry : best),
    null,
  )
  return peak && peak.total > 0 ? { hour: peak.hour, total: peak.total } : null
}

/// English weekday names for the day count behind the per-day figure (`2
/// Wednesdays`). The weekday value itself renders in `LOCALE`; the count stays
/// in the label language, like every other string on the card.
const WEEKDAY_NAMES = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday']

/// The label of a day count: `1 Wednesday`, `48 Wednesdays`.
function dayCountLabel(weekday: number, days: number): string {
  const name = WEEKDAY_NAMES[weekday - 1]
  if (name === undefined) return days === 1 ? 'day' : 'days'
  return days === 1 ? name : `${name}s`
}

/// The mean bikes per occurrence of one weekday, rounded to the nearest bike.
/// `null` when the payload carries no day count (a payload served before #106):
/// `total / unknown` must never be presented as a per-day figure.
function meanPerDay(entry: WeekdayTotal): number | null {
  const days = entry.days ?? 0
  return days > 0 ? Math.round(entry.total / days) : null
}

/// The peak weekday (ISO 1 = Monday .. 7 = Sunday); `null` when there is no
/// traffic at all.
///
/// `weekday_radar.total` is a sum over **every** occurrence of that weekday in
/// the window, so ranking by the raw total would compare e.g. 48 Wednesdays
/// against 49 Mondays. The peak is taken on the per-day figure whenever the
/// payload supplies the divisor, and the fact prints that same figure.
function busiestWeekday(weekday_radar: WeekdayTotal[]): {
  weekday: number
  total: number
  mean: number | null
  days: number | null
} | null {
  let best: { entry: WeekdayTotal; perDay: number } | null = null
  for (const entry of weekday_radar) {
    if (entry.total <= 0) continue
    const perDay = meanPerDay(entry) ?? entry.total
    if (best === null || perDay > best.perDay) best = { entry, perDay }
  }
  if (best === null) return null
  return {
    weekday: best.entry.weekday,
    total: best.entry.total,
    mean: meanPerDay(best.entry),
    days: best.entry.days ?? null,
  }
}

/// Formats a 0-23 hour as a locale `HH:00` value.
function hourLabel(hour: number): string {
  return new Date(0, 0, 0, hour).toLocaleTimeString(LOCALE, {
    hour: '2-digit',
    minute: '2-digit',
  })
}

/// The locale long weekday name of an ISO weekday (1 = Monday).
function weekdayLabel(weekday: number): string {
  // 2021-01-04 is a Monday, so ISO weekday 1..7 maps onto that week.
  const date = new Date(2021, 0, 4 + (weekday - 1))
  return date.toLocaleDateString(LOCALE, { weekday: 'long' })
}

/// Derives the key facts for the selected timeframe from the graph card. Facts
/// whose input is empty are skipped, and no minimum values are ever shown
/// (empty days/hours would read 0).
export function computeKeyFacts(period: KeyFactsInput): KeyFact[] {
  const facts: KeyFact[] = []

  if (period.current.length > 0) {
    const total = period.current.reduce((acc, bucket) => acc + bucket.total, 0)
    facts.push({
      key: 'total_bikes',
      label: 'Total bikes in selection',
      value: formatNumber(total),
      unit: 'bikes',
    })
  }

  const day = busiestDay(period.current)
  if (day !== null) {
    facts.push({
      key: 'busiest_day',
      label: 'Busiest day in range',
      value: formatFullDate(day.date.getTime()),
      detail: `${formatNumber(day.total)} bikes`,
    })
  }

  const peakHour = busiestHour(period.hourly)
  if (peakHour) {
    facts.push({
      key: 'busiest_hour',
      label: 'Busiest hour',
      value: hourLabel(peakHour.hour),
      detail: `${formatNumber(peakHour.total)} bikes`,
    })
  }

  const peakWeekday = busiestWeekday(period.weekday_radar)
  if (peakWeekday) {
    // `total` sums every occurrence of that weekday, so printing it as a bare
    // bike count claims a single day (#106). With the payload's day count the
    // box shows the honest per-day figure and names its divisor; without one
    // it falls back to labelling the value as a ranged total.
    const perDay =
      peakWeekday.mean === null
        ? null
        : `${formatNumber(peakWeekday.mean)} bikes/day · ${peakWeekday.days} ${dayCountLabel(
            peakWeekday.weekday,
            peakWeekday.days ?? 1,
          )}`
    facts.push({
      key: 'busiest_weekday',
      label: perDay === null ? 'Busiest weekday' : 'Busiest weekday (average)',
      value: weekdayLabel(peakWeekday.weekday),
      detail: perDay ?? `${formatNumber(peakWeekday.total)} bikes in range`,
    })
  }

  return facts
}

/// The key-facts row for the "Detailed statistics" section, styled like the
/// overview's `MetricCard` boxes (bordered box: label, large value, unit or
/// detail line) and laid out in the same four-column grid.
export function KeyFacts({ facts }: Readonly<{ facts: KeyFact[] }>) {
  if (facts.length === 0) return null
  return (
    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
      {facts.map((fact) => (
        <div key={fact.key} className="rounded-md border p-3">
          <p className="text-sm font-medium">{fact.label}</p>
          <p className="text-2xl font-semibold leading-tight">
            {fact.value}
            {fact.unit && (
              <span className="ml-1 text-xs font-normal text-muted-foreground">{fact.unit}</span>
            )}
          </p>
          {fact.detail && <p className="mt-1 text-xs text-muted-foreground">{fact.detail}</p>}
        </div>
      ))}
    </div>
  )
}
