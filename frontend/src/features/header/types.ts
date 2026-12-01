/// Whole-system statistics for the header (from GET /api/bff/global-summary).
export interface GlobalSummary {
  station_count: number
  channel_count: number
  bikes_last_day_total: number
  last_update: string | null
}

/// Backend application version (from GET /api/bff/version).
export interface VersionResponse {
  version: string
}

/// One user table of the database storage footprint (`GET /api/bff/storage`).
/// Sizes are raw bytes; the UI formats them.
export interface DatabaseStorageTable {
  name: string
  total_bytes: number
  heap_bytes: number
  index_bytes: number
  row_estimate: number
  dead_tuples: number
  last_autovacuum: string | null
}

/// The database storage footprint shown in the header info dialog
/// (`GET /api/bff/storage`), all sizes in raw bytes.
export interface DatabaseStorage {
  database_size_bytes: number
  table_size_bytes: number
  table_count: number
  tables: DatabaseStorageTable[]
  other_tables_bytes: number
}
