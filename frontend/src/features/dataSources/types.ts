/// Types for the data-sources pages (BFF `data-sources` + `data-sources/{id}`).

export interface DataSourceSummary {
  id: string
  name: string
  provider_type: string
  /// The last **successful** import of this data source.
  last_updated_at: string | null
  station_count: number
  channel_count: number
  /// URL of the logo content; empty means the provider serves no logo, so the
  /// UI falls back to the bundled data-source SVG.
  image_url: string
  /// The newest per-source import run (status shown in the list).
  last_import: DataSourceImport | null
}

export interface DataSourceMapStation {
  id: string
  name: string
  latitude: number
  longitude: number
  status: 'active' | 'inactive'
}

export interface DataSourceImport {
  status: 'RUNNING' | 'FINISHED' | 'FAILED'
  started_at: string
  finished_at: string | null
  duration_seconds: number | null
  failure_message: string | null
  warning_count: number
  error_count: number
  added_measurements: number
  added_stations: number
}

/// One page of the per-data-source import-run history
/// (`GET /api/bff/data-sources/{id}/imports`).
export interface DataSourceImports {
  /// Runs newest first (at most `limit` of them).
  items: DataSourceImport[]
  /// Total number of runs of the data source, independent of the page window.
  total: number
  /// Number of newest runs skipped (the page start).
  offset: number
  /// Maximum page size the server applied.
  limit: number
  /// Average duration (seconds) over **all** finished runs of the source.
  average_duration_seconds: number | null
}

export interface DataSourceDetail {
  id: string
  name: string
  provider_type: string
  image_url: string
  station_count: number
  channel_count: number
  last_updated_at: string | null
  /// The incremental import watermark: everything on/before this timestamp has
  /// been imported. `null` means "not yet imported" (full re-import).
  imported_until: string | null
  /// Earliest measurement timestamp across the source's channels.
  first_data_at: string | null
  /// Latest measurement timestamp across the source's channels.
  last_data_at: string | null
  has_historical: boolean
  has_real_time: boolean
  /// `true`/`false` only while the stored coverage answer still covers the
  /// current month; `null` means it was last checked up to
  /// `coverage_checked_until` and has not been re-verified since.
  has_full_current_year: boolean | null
  /// End of the local month the coverage answer covers (the instant it stops
  /// being reported). `null` when no answer was recorded.
  coverage_checked_until: string | null
  last_import: DataSourceImport | null
  /// When the aggregates above were computed. They only change after an import,
  /// so this is what the overview's "as of" label shows.
  aggregates_computed_at: string
}

/// The map slice of a data source (`GET /api/bff/data-sources/{id}/stations`).
export interface DataSourceStations {
  id: string
  /// The source's name (the map's accessible label).
  name: string
  /// The positioned counting stations of the data source (map markers).
  stations: DataSourceMapStation[]
}

/// The live run of a data source (`GET /api/bff/data-sources/{id}/status`).
export interface DataSourceStatus {
  id: string
  last_import: DataSourceImport | null
}
