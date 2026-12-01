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

/// Calendar month (`Dezember 2026`) for month-granular labels such as the
/// coverage answer's expiry. A missing/unparsable instant renders a neutral
/// fallback so the label never claims a month it does not know.
export function formatMonth(iso: string | null): string {
  if (!iso) return 'an earlier month'
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return 'an earlier month'
  return date.toLocaleDateString(LOCALE, { month: 'long', year: 'numeric' })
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

/// Byte units used by [`formatBytes`]: binary (1024-based) sizes shown with the
/// familiar `B`/`kB`/`MB`/`GB` labels (the strict IEC names are `KiB`/`MiB`/…).
const BYTE_UNITS = ['B', 'kB', 'MB', 'GB', 'TB', 'PB'] as const

/// Formats a raw byte count as a human size (`0 B`, `999 B`, `1 kB`, `1.5 kB`,
/// `3.4 GB`).
///
/// Binary units (1024-based, shown as `B`/`kB`/`MB`/`GB`), one decimal below 10
/// units, whole units above, deliberately **not** locale-grouped and with a dot
/// decimal. This is the operator-friendly format, *not* a copy of Postgres'
/// `pg_size_pretty`: that promotes a unit only at ten of the next size and
/// labels plain bytes `bytes` (`3481 MB`, not `3.4 GB`; `1023 bytes`, not
/// `1023 B`). The API returns raw bytes, so a cross-check against
/// `pg_database_size(...)` is possible — the e2e test does exactly that.
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  let value = bytes
  let unit = 0
  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024
    unit += 1
  }
  const decimals = value < 10 ? 1 : 0
  const rounded = unit === 0 ? Math.round(value) : Number(value.toFixed(decimals))
  return `${rounded} ${BYTE_UNITS[unit]}`
}

/// `part` as a percentage of `total`, one decimal (`99.1 %`).
///
/// Shows `0 %` when `total` is not a positive finite number, so a share never
/// renders as `NaN`.
export function formatPercent(part: number, total: number): string {
  if (!Number.isFinite(part) || !Number.isFinite(total) || total <= 0) return '0 %'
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
