import { describe, expect, it } from 'vitest'
import {
  escapeHtml,
  formatBytes,
  formatFullDate,
  formatFullDateTime,
  formatNumber,
  formatPercent,
  formatTimestamp,
  formatWeekday,
} from './format'

describe('formatNumber', () => {
  it('groups thousands with commas and keeps a dot decimal', () => {
    expect(formatNumber(0)).toBe('0')
    expect(formatNumber(1234)).toBe('1,234')
    expect(formatNumber(31_130)).toBe('31,130')
    expect(formatNumber(1000000)).toBe('1,000,000')
  })
})

describe('formatTimestamp', () => {
  it('returns "never" for null, empty and unparseable values', () => {
    expect(formatTimestamp(null)).toBe('never')
    expect(formatTimestamp('')).toBe('never')
    expect(formatTimestamp('not-a-date')).toBe('never')
  })

  it('formats a valid ISO timestamp as a short day-month-year en-GB date-time', () => {
    // The short style renders day/month/year with a 24-hour time
    // ("15/06/2024, 14:00"); a regex keeps the assertion independent of the
    // runner's time zone.
    expect(formatTimestamp('2024-06-15T12:00:00Z')).toMatch(/^\d{2}\/\d{2}\/\d{4}, \d{2}:\d{2}$/)
  })
})

describe('formatFullDate', () => {
  it('formats a local date as DD/MM/YYYY', () => {
    expect(formatFullDate(new Date(1998, 11, 31).getTime())).toBe('31/12/1998')
  })
})

describe('formatFullDateTime', () => {
  it('formats a local date-time with date and a 24-hour time', () => {
    expect(formatFullDateTime(new Date(1998, 11, 31, 14, 5).getTime())).toBe('31/12/1998, 14:05')
  })
})

describe('formatWeekday', () => {
  it('names ISO weekdays in English', () => {
    // 1 = Monday .. 7 = Sunday, long form for the key-fact boxes.
    expect(formatWeekday(1)).toBe('Monday')
    expect(formatWeekday(3)).toBe('Wednesday')
    expect(formatWeekday(7)).toBe('Sunday')
  })

  it('shortens weekdays without a trailing dot', () => {
    // The axis form: de-DE printed "Mo.", en-GB prints "Mon" (no dot), which is
    // the shape the e2e tick assertion pins.
    expect(formatWeekday(1, 'short')).toBe('Mon')
    expect(formatWeekday(3, 'short')).toBe('Wed')
    expect(formatWeekday(7, 'short')).toBe('Sun')
  })
})

describe('formatBytes', () => {
  it('renders zero and invalid values as 0 B', () => {
    expect(formatBytes(0)).toBe('0 B')
    expect(formatBytes(-1)).toBe('0 B')
    expect(formatBytes(Number.NaN)).toBe('0 B')
    expect(formatBytes(Number.POSITIVE_INFINITY)).toBe('0 B')
  })

  it('keeps whole bytes below 1 kB and rounds them', () => {
    expect(formatBytes(1)).toBe('1 B')
    expect(formatBytes(999)).toBe('999 B')
    expect(formatBytes(1023)).toBe('1023 B')
  })

  it('switches to binary units at the 1024 boundary', () => {
    expect(formatBytes(1024)).toBe('1 kB')
    expect(formatBytes(1536)).toBe('1.5 kB')
    expect(formatBytes(1024 * 1024)).toBe('1 MB')
    expect(formatBytes(1_048_576 * 1.5)).toBe('1.5 MB')
    expect(formatBytes(1024 ** 3)).toBe('1 GB')
    expect(formatBytes(1024 ** 4)).toBe('1 TB')
  })

  it('rounds larger values to whole units', () => {
    // A ~3.4 GiB database (3_650_722_201 bytes). `pg_size_pretty` would print
    // `3481 MB` — it only promotes at ten of the next unit — so this format is
    // deliberately not psql output.
    expect(formatBytes(3_650_722_201)).toBe('3.4 GB')
    expect(formatBytes(340 * 1024 ** 2)).toBe('340 MB')
  })

  it('handles huge values and caps at petabytes', () => {
    expect(formatBytes(5.5e15)).toBe('4.9 PB')
    expect(formatBytes(Number.MAX_SAFE_INTEGER)).toBe('8 PB')
  })
})

describe('formatPercent', () => {
  it('renders one decimal and stays NaN-free', () => {
    expect(formatPercent(3, 4)).toBe('75 %')
    expect(formatPercent(3_400_000_000, 3_500_000_000)).toBe('97.1 %')
    expect(formatPercent(0, 100)).toBe('0 %')
    expect(formatPercent(5, 0)).toBe('0 %')
    expect(formatPercent(Number.NaN, 10)).toBe('0 %')
  })
})

describe('escapeHtml', () => {
  // Compare numeric char codes so the assertion never stores (or is distorted
  // by) an HTML-entity sequence in source or output.
  const codes = (value: string): number[] => [...value].map((char) => char.charCodeAt(0))

  it('escapes the five HTML-significant characters', () => {
    expect(codes(escapeHtml('<'))).toEqual([38, 108, 116, 59]) // "<"
    expect(codes(escapeHtml('>'))).toEqual([38, 103, 116, 59]) // ">"
    expect(codes(escapeHtml('&'))).toEqual([38, 97, 109, 112, 59]) // "&"
    expect(codes(escapeHtml('"'))).toEqual([38, 113, 117, 111, 116, 59]) // """
    expect(codes(escapeHtml("'"))).toEqual([38, 35, 51, 57, 59]) // "'"
  })

  it('leaves strings without special characters untouched', () => {
    expect(escapeHtml('plain text')).toBe('plain text')
  })
})
