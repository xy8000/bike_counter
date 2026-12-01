/// Locale-aware formatting helpers shared across the UI.
///
/// The single `LOCALE` constant is the central place to switch the UI language
/// later (e.g. `de-DE` → `en-GB`): every formatter below derives from it.
export const LOCALE = 'de-DE'

export function formatNumber(value: number): string {
  return new Intl.NumberFormat(LOCALE).format(value)
}

export function formatTimestamp(iso: string | null): string {
  if (!iso) return 'never'
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return 'never'
  return date.toLocaleString(LOCALE, { dateStyle: 'short', timeStyle: 'short' })
}

/// Full date reference (`31.12.1998`) for chart tooltips.
export function formatFullDate(time: number): string {
  return new Date(time).toLocaleDateString(LOCALE, {
    day: '2-digit',
    month: '2-digit',
    year: 'numeric',
  })
}

/// Full date + time reference (`31.12.1998, 14:00`) for chart tooltips.
export function formatFullDateTime(time: number): string {
  return new Date(time).toLocaleString(LOCALE, {
    day: '2-digit',
    month: '2-digit',
    year: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  })
}

/// Byte units used by [`formatBytes`], binary (1024-based) like Postgres'
/// `pg_size_pretty`, so a value shown in the UI matches `\dt+` in `psql`.
const BYTE_UNITS = ['B', 'kB', 'MB', 'GB', 'TB', 'PB'] as const

/// Formats a raw byte count as a human size (`0 B`, `999 B`, `1 kB`, `1.5 kB`,
/// `3.4 GB`).
///
/// Deliberately **not** locale-grouped and with a dot decimal: the operator
/// compares these numbers with the `pg_size_pretty` output of `psql`, which uses
/// the same binary units and separator. One decimal below 10 units keeps the
/// small sizes readable; larger values are rounded to whole units.
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  let value = bytes
  let unit = 0
  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024
    unit += 1
  }
  const rounded = unit === 0 ? Math.round(value) : Number(value.toFixed(value < 10 ? 1 : 0))
  return `${rounded} ${BYTE_UNITS[unit]}`
}

/// `part` as a percentage of `total`, one decimal (`99.1 %`).
///
/// Shows `0 %` when `total` is not positive, so a share never renders as `NaN`.
export function formatPercent(part: number, total: number): string {
  if (!Number.isFinite(part) || !(total > 0)) return '0 %'
  return `${Math.round((part / total) * 1000) / 10} %`
}

/// Escape HTML so untrusted backend strings can be embedded safely.
export function escapeHtml(value: string): string {
  const ampersand = String.fromCodePoint(38)
  return value.replace(/[&<>"']/g, (char) => {
    const replacements: Record<string, string> = {
      '&': ampersand + 'amp;',
      '<': ampersand + 'lt;',
      '>': ampersand + 'gt;',
      '"': ampersand + 'quot;',
      "'": ampersand + '#39;',
    }
    return replacements[char] ?? char
  })
}
