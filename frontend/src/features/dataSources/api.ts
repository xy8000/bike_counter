import { safePathSegment } from '../../lib/apiUrl'
import { getJson } from '../../lib/bff'
import type {
  DataSourceDetail,
  DataSourceImports,
  DataSourceStations,
  DataSourceStatus,
  DataSourceSummary,
} from './types'

/// The data-sources overview (one section per configured data source).
export async function fetchDataSources(): Promise<DataSourceSummary[]> {
  const data = await getJson<{ items: DataSourceSummary[] }>('/api/bff/data-sources')
  return data.items
}

/// The detail payload of one data source (stats + badges, no map stations).
export async function fetchDataSourceDetail(id: string): Promise<DataSourceDetail> {
  return getJson<DataSourceDetail>(`/api/bff/data-sources/${safePathSegment(id)}`)
}

/// The map slice of one data source (name + positioned stations). Its own
/// request so the map renders without waiting for the aggregate payload.
export async function fetchDataSourceStations(id: string): Promise<DataSourceStations> {
  return getJson<DataSourceStations>(`/api/bff/data-sources/${safePathSegment(id)}/stations`)
}

/// The live run of one data source (newest run + its counters). Polled while an
/// import runs instead of re-reading the aggregate payload every 5 s.
export async function fetchDataSourceStatus(id: string): Promise<DataSourceStatus> {
  return getJson<DataSourceStatus>(`/api/bff/data-sources/${safePathSegment(id)}/status`)
}

/// Default page size of the import-run history. The API keeps its own default of
/// 50 (`DEFAULT_IMPORT_PAGE_LIMIT`); the UI starts smaller and always sends an
/// explicit `limit` (issue #62).
export const IMPORT_PAGE_SIZE = 10

/// The page-size presets offered in the UI (issue #62).
export const IMPORT_PAGE_SIZE_OPTIONS: readonly number[] = [10, 25, 50, 100]

/// The bounds the API enforces (`limit.clamp(1, 500)`). The UI clamps to the same
/// range so a hand-edited URL cannot request a size the server would silently
/// change underneath the user.
export const IMPORT_PAGE_SIZE_MIN = 1
export const IMPORT_PAGE_SIZE_MAX = 500

/// Parses the `page_size` query parameter: absent or not a positive integer falls
/// back to `IMPORT_PAGE_SIZE`, everything else is clamped to the API bounds.
export function parsePageSizeParam(raw: string | null): number {
  if (raw === null || !/^\d+$/.test(raw.trim())) return IMPORT_PAGE_SIZE
  const parsed = Number.parseInt(raw, 10)
  if (!Number.isSafeInteger(parsed) || parsed < IMPORT_PAGE_SIZE_MIN) return IMPORT_PAGE_SIZE
  return Math.min(IMPORT_PAGE_SIZE_MAX, parsed)
}

/// Parses the 1-based `page` query parameter: absent, non-numeric or below 1
/// starts at the first page.
export function parsePageParam(raw: string | null): number {
  if (raw === null || !/^\d+$/.test(raw.trim())) return 1
  const parsed = Number.parseInt(raw, 10)
  if (!Number.isSafeInteger(parsed) || parsed < 1) return 1
  return parsed
}

/// How often a running import is polled for its live status and counters.
export const IMPORT_POLL_INTERVAL_MS = 5000

/// One page of the import-run history of a data source, newest first, plus the
/// total count and the average duration over all finished runs.
export async function fetchDataSourceImports(
  id: string,
  offset = 0,
  limit = IMPORT_PAGE_SIZE,
): Promise<DataSourceImports> {
  const params = new URLSearchParams({ offset: String(offset), limit: String(limit) })
  const safeId = safePathSegment(id)
  return getJson<DataSourceImports>(`/api/bff/data-sources/${safeId}/imports?${params.toString()}`)
}
