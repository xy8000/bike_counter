import type { DatabaseStorage, GlobalSummary, VersionResponse } from './types'
import { fetchPayload } from '../../lib/maintenance'

/// Load the whole-system summary for the header. With `excludeNewStations` (the
/// Bike-Trends setting) the "bikes / last day" total only counts stations that
/// already existed before the comparison day.
export async function fetchGlobalSummary(excludeNewStations: boolean): Promise<GlobalSummary> {
  const query = excludeNewStations ? '?exclude_new_stations=true' : ''
  const response = await fetchPayload(`/api/bff/global-summary${query}`, 'global summary')
  return response.json() as Promise<GlobalSummary>
}

/// Load the backend application version for the header version dialog.
export async function fetchBackendVersion(): Promise<string> {
  const response = await fetchPayload('/api/bff/version', 'version')
  const data = (await response.json()) as VersionResponse
  return data.version
}

/// Load the database storage footprint for the header info dialog. Fetched when
/// the dialog opens (never on page load), because catalog sizes are not needed
/// to render any page.
export async function fetchDatabaseStorage(): Promise<DatabaseStorage> {
  const response = await fetchPayload('/api/bff/storage', 'storage')
  return (await response.json()) as DatabaseStorage
}
