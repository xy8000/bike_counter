//! Read models + driving ports for the per-data-source overview / detail pages
//! served by the BFF data-sources endpoints.
//!
//! The overview aggregates the persisted counts (stations, channels) and the
//! last successful update per configured data source. The detail additionally
//! derives the measurement facts ("first data from", recency), the feature
//! badges (historical / real-time / full current year coverage) and the last
//! per-source import run (status, duration, failure message plus the warning /
//! error counters of that run).
//!
//! The detail numbers are served from a stored snapshot
//! ([`read_model::DataSourceAnalyticsSnapshot`]) that the import job writes when
//! a run finishes; the map needs only the source's stations, which are served by
//! their own endpoint so the page does not gate the whole render on the
//! aggregate payload.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::core::domain::assets::asset::value_objects::AssetId;
use crate::core::domain::counting_stations::counting_station::CountingStation;
use crate::core::domain::data_source::data_source::DataSource;
use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
use crate::core::domain::data_source::import_run::{DataImportRun, ImportRunPage};
use crate::core::domain::error::DomainError;

pub mod read_model;
pub mod repository_port;

pub use read_model::DataSourceAnalyticsSnapshot;
pub use repository_port::DataSourceAnalyticsSnapshotStore;

/// One row of the data-sources overview: the persisted data source plus its
/// station/channel counts. The BFF resolves the logo image URL from
/// `logo_asset_id`.
#[derive(Debug, Clone)]
pub struct DataSourceOverview {
    pub id: Uuid,
    pub name: String,
    pub provider_type: String,
    /// The last **successful** import of this data source (per-source success
    /// marker, survives partial multi-source runs).
    pub last_updated_at: Option<DateTime<Utc>>,
    pub station_count: usize,
    pub channel_count: usize,
    pub logo_asset_id: Option<AssetId>,
    /// The newest per-source import run (drives the status shown in the list).
    pub last_import: Option<DataImportRun>,
}

/// The detail payload of one data source: everything the detail page needs
/// except the image URL (which the BFF resolves from `logo_asset_id`) and the
/// map stations (served by [`DataSourceStations`]).
#[derive(Debug, Clone)]
pub struct DataSourceDetail {
    pub data_source: DataSource,
    pub station_count: usize,
    pub channel_count: usize,
    /// Earliest measurement timestamp across the source's channels.
    pub first_data_at: Option<DateTime<Utc>>,
    /// Latest measurement timestamp across the source's channels.
    pub last_data_at: Option<DateTime<Utc>>,
    /// "Historical data": first data older than one year before `now`.
    pub has_historical: bool,
    /// "Real-time data": last data within 24 hours of `now`.
    pub has_real_time: bool,
    /// "Full current year coverage" as far as the stored answer can vouch:
    /// `Some(true)`/`Some(false)` is a genuinely checked answer that still
    /// covers `now` (see `coverage_checked_until`); `None` means the answer was
    /// only checked up to an earlier month, so the UI says "not checked since
    /// …" instead of rendering a false "No".
    pub has_full_current_year: Option<bool>,
    /// The end of the local calendar month the stored coverage answer covers.
    /// `None` when no checked-until instant was recorded.
    pub coverage_checked_until: Option<DateTime<Utc>>,
    /// The newest per-source import run, if any. When the payload is served from
    /// the snapshot, this is the run the numbers were computed from.
    pub last_import: Option<DataImportRun>,
    /// WARNING/ERROR provider-message counters recorded since the last import
    /// started.
    pub last_import_warnings: i64,
    pub last_import_errors: i64,
    /// When the aggregates in this payload were computed. `now` for the
    /// on-demand fallback, the stored instant for a served snapshot.
    pub aggregates_computed_at: DateTime<Utc>,
}

/// The map slice of one data source: its name (the map's accessible label) and
/// every counting station it provides.
#[derive(Debug, Clone)]
pub struct DataSourceStations {
    pub data_source_id: Uuid,
    pub name: String,
    pub stations: Vec<CountingStation>,
}

/// The live run view the page polls while an import is running: the newest
/// run plus the provider-message counters recorded since it started.
#[derive(Debug, Clone)]
pub struct DataSourceLastImport {
    pub run: DataImportRun,
    pub warnings: i64,
    pub errors: i64,
}

/// Read access to the per-data-source analytics. Implemented by
/// `DataSourceAnalyticsService`; consumed by the BFF data-sources handlers.
pub trait DataSourceAnalyticsServicePort: Send + Sync {
    fn overview(&self) -> Result<Vec<DataSourceOverview>, DomainError>;
    fn detail(&self, id: DataSourceId) -> Result<DataSourceDetail, DomainError>;

    /// The source's name and counting stations (the detail map).
    fn stations(&self, id: DataSourceId) -> Result<DataSourceStations, DomainError>;

    /// The newest run plus its live warning/error counters, if the source ever
    /// imported. `NotFound` when the source does not exist.
    fn last_import(&self, id: DataSourceId) -> Result<Option<DataSourceLastImport>, DomainError>;

    /// One newest-first page of a source's import runs plus the total count and
    /// the average duration over all finished runs.
    fn imports_page(
        &self,
        id: DataSourceId,
        offset: usize,
        limit: usize,
    ) -> Result<ImportRunPage, DomainError>;
}

/// The write side of the read model, implemented by
/// `DataSourceAnalyticsService` and called by the import job — the job decides
/// *when*, this port decides *what* to compute and how to store it.
pub trait DataSourceAnalyticsReadModelPort: Send + Sync {
    /// Recomputes the snapshot of `id` from the finished run `run_id` and
    /// stores it. Idempotent per run: when the stored row already came from
    /// that run and is fresh, nothing is recomputed. A source without a stored
    /// row is computed from its current data.
    fn preload(&self, id: DataSourceId, run_id: Uuid) -> Result<(), DomainError>;

    /// Marks the stored snapshot stale after a failed or cancelled import,
    /// keeping its numbers until the next read recomputes them.
    fn invalidate(&self, id: DataSourceId) -> Result<(), DomainError>;
}
