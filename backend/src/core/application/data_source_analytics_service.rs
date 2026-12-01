//! Application service aggregating the per-data-source overview / detail read
//! models served by the BFF data-sources endpoints.

use std::sync::Arc;

use chrono::{DateTime, Datelike, TimeZone, Utc};
use chrono_tz::Tz;
use uuid::Uuid;

use crate::core::domain::channels::repository_port::ChannelRepository;
use crate::core::domain::counting_stations::counting_station::value_objects as station_vo;
use crate::core::domain::counting_stations::repository_port::CountingStationRepository;
use crate::core::domain::data_source::data_source::DataSource;
use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
use crate::core::domain::data_source::import_run::ImportRunPage;
use crate::core::domain::data_source::import_run_port::DataImportRunRepository;
use crate::core::domain::data_source::provider_message::ProviderMessageSeverity;
use crate::core::domain::data_source::provider_message_port::ProviderMessageStore;
use crate::core::domain::data_source::repository_port::DataSourceRepository;
use crate::core::domain::data_source_analytics::{
    DataSourceAnalyticsReadModelPort, DataSourceAnalyticsServicePort, DataSourceAnalyticsSnapshot,
    DataSourceAnalyticsSnapshotStore, DataSourceDetail, DataSourceLastImport, DataSourceOverview,
    DataSourceStations,
};
use crate::core::domain::error::DomainError;
use crate::core::domain::measurements::repository_port::MeasurementRepository;

/// Aggregates per-data-source facts for the BFF data-sources pages.
pub struct DataSourceAnalyticsService {
    data_source_repository: Arc<dyn DataSourceRepository + Send + Sync>,
    counting_station_repository: Arc<dyn CountingStationRepository + Send + Sync>,
    channel_repository: Arc<dyn ChannelRepository + Send + Sync>,
    measurement_repository: Arc<dyn MeasurementRepository + Send + Sync>,
    import_run_repository: Arc<dyn DataImportRunRepository + Send + Sync>,
    provider_message_store: Arc<dyn ProviderMessageStore + Send + Sync>,
    /// The persisted snapshot the detail payload is served from. The import job
    /// fills it; this service is also its on-demand fallback writer.
    snapshot_store: Arc<dyn DataSourceAnalyticsSnapshotStore + Send + Sync>,
}

impl DataSourceAnalyticsService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        data_source_repository: Arc<dyn DataSourceRepository + Send + Sync>,
        counting_station_repository: Arc<dyn CountingStationRepository + Send + Sync>,
        channel_repository: Arc<dyn ChannelRepository + Send + Sync>,
        measurement_repository: Arc<dyn MeasurementRepository + Send + Sync>,
        import_run_repository: Arc<dyn DataImportRunRepository + Send + Sync>,
        provider_message_store: Arc<dyn ProviderMessageStore + Send + Sync>,
        snapshot_store: Arc<dyn DataSourceAnalyticsSnapshotStore + Send + Sync>,
    ) -> Self {
        Self {
            data_source_repository,
            counting_station_repository,
            channel_repository,
            measurement_repository,
            import_run_repository,
            provider_message_store,
            snapshot_store,
        }
    }

    pub fn overview(&self) -> Result<Vec<DataSourceOverview>, DomainError> {
        self.data_source_repository
            .find_all()?
            .into_iter()
            .map(|data_source| {
                let source_id = station_vo::DataSourceId(data_source.id.0);
                let station_count = self
                    .counting_station_repository
                    .count_by_data_source_id(source_id)?;
                let channel_count = self
                    .channel_repository
                    .channel_ids_by_data_source_id(source_id)?
                    .len();
                // The last per-source import run drives the status shown in the
                // list (succeeded / running / failed) and the "running for …"
                // duration while an import is in progress.
                let last_import = self
                    .import_run_repository
                    .latest_by_data_source(data_source.id)?;
                Ok(DataSourceOverview {
                    id: data_source.id.0,
                    name: data_source.name.0,
                    provider_type: data_source.provider_type.0,
                    last_updated_at: data_source.last_updated_at,
                    station_count,
                    channel_count,
                    logo_asset_id: data_source.logo_asset_id,
                    last_import,
                })
            })
            .collect()
    }

    pub fn detail(&self, id: DataSourceId) -> Result<DataSourceDetail, DomainError> {
        let data_source = self.require_data_source(id)?;
        let now = Utc::now();
        // The aggregates only change when an import runs, so the common case is
        // a primary-key read of the stored snapshot (issue #67). A source that
        // was never preloaded — brand new, or its row was dropped — is computed
        // once and stored, so the served numbers are never worse than the
        // per-request computation this replaces.
        let snapshot = match self.current_snapshot(id)? {
            Some(snapshot) => snapshot,
            None => self.compute_and_store(&data_source, now)?,
        };
        Ok(snapshot.into_detail(data_source, now))
    }

    /// The map slice: the source's name and every counting station it provides.
    /// Its own request so the map does not wait for the aggregate payload.
    pub fn stations(&self, id: DataSourceId) -> Result<DataSourceStations, DomainError> {
        let data_source = self.require_data_source(id)?;
        let stations = self
            .counting_station_repository
            .find_by_data_source_id(station_vo::DataSourceId(id.0))?;
        Ok(DataSourceStations {
            data_source_id: id.0,
            name: data_source.name.0,
            stations,
        })
    }

    /// The newest run plus its live warning/error counters. Three indexed
    /// lookups, which is what the page polls every 5 s while an import runs
    /// instead of re-reading the whole detail payload.
    pub fn last_import(
        &self,
        id: DataSourceId,
    ) -> Result<Option<DataSourceLastImport>, DomainError> {
        self.require_data_source(id)?;
        let Some(run) = self.import_run_repository.latest_by_data_source(id)? else {
            return Ok(None);
        };
        let (warnings, errors) = self.message_counts(id, &run)?;
        Ok(Some(DataSourceLastImport {
            run,
            warnings,
            errors,
        }))
    }

    fn require_data_source(&self, id: DataSourceId) -> Result<DataSource, DomainError> {
        self.data_source_repository
            .find_by_id(id)?
            .ok_or(DomainError::NotFound(id.0))
    }

    /// The stored snapshot when it may be served as-is.
    fn current_snapshot(
        &self,
        id: DataSourceId,
    ) -> Result<Option<DataSourceAnalyticsSnapshot>, DomainError> {
        Ok(self
            .snapshot_store
            .find(id)?
            .filter(DataSourceAnalyticsSnapshot::is_current))
    }

    /// Computes the snapshot and stores it. A failed store write is logged and
    /// the computed payload is still served: the read model accelerates the
    /// page, it must never make it unavailable (the numbers are unaffected).
    fn compute_and_store(
        &self,
        data_source: &DataSource,
        now: DateTime<Utc>,
    ) -> Result<DataSourceAnalyticsSnapshot, DomainError> {
        let snapshot = self.compute_snapshot(data_source, now)?;
        if let Err(error) = self.snapshot_store.upsert(&snapshot) {
            tracing::warn!(
                "Could not store the analytics snapshot of data source {:?}: {error:?}",
                data_source.id.0
            );
        }
        Ok(snapshot)
    }

    /// The one computation of the per-source aggregates. It used to run on every
    /// detail request; it now runs at the end of an import (or once as the
    /// fallback), and produces exactly the numbers the request path produced.
    fn compute_snapshot(
        &self,
        data_source: &DataSource,
        now: DateTime<Utc>,
    ) -> Result<DataSourceAnalyticsSnapshot, DomainError> {
        let id = data_source.id;
        let source_id = station_vo::DataSourceId(id.0);

        let stations = self
            .counting_station_repository
            .find_by_data_source_id(source_id)?;
        let channel_count = self.channel_repository.count_by_data_source_id(source_id)?;

        // First/last data come from the persisted per-source measurement bounds
        // (maintained by the import flow), not from scanning the source's whole
        // measurement history — those `DISTINCT ON` scans read every stored row
        // of large sources such as Hamburg (20.9M rows) and made the detail
        // page take seconds.
        let first_data_at = data_source.first_measurement_at;
        let last_data_at = data_source.last_measurement_at;

        let timezone = stations
            .first()
            .map(|station| station.timezone.0.clone())
            .unwrap_or_else(|| "UTC".to_string());
        // "Full current year coverage" needs to know that every local month of
        // the current year has at least one measurement. Instead of aggregating
        // the source's whole current-year history (slow for high-frequency
        // sources such as Hamburg), probe one cheap index seek per month window.
        let windows = current_year_month_windows(&timezone, now);
        let month_presence = self
            .measurement_repository
            .has_measurements_in_windows(source_id, &windows)?;

        let last_import = self.import_run_repository.latest_by_data_source(id)?;
        let (last_import_warnings, last_import_errors) = match &last_import {
            Some(run) => self.message_counts(id, run)?,
            None => (0, 0),
        };

        Ok(DataSourceAnalyticsSnapshot {
            data_source_id: id,
            station_count: stations.len(),
            channel_count,
            first_data_at,
            last_data_at,
            has_full_current_year: !month_presence.is_empty()
                && month_presence.iter().all(|present| *present),
            coverage_checked_until: Some(end_of_local_month(&timezone, now)),
            last_import,
            last_import_warnings,
            last_import_errors,
            computed_at: now,
            stale: false,
        })
    }

    /// WARNING/ERROR provider-message counters recorded since the run started.
    fn message_counts(
        &self,
        id: DataSourceId,
        run: &crate::core::domain::data_source::import_run::DataImportRun,
    ) -> Result<(i64, i64), DomainError> {
        Ok((
            self.provider_message_store.count_since(
                id,
                ProviderMessageSeverity::Warning,
                run.started_at,
            )?,
            self.provider_message_store.count_since(
                id,
                ProviderMessageSeverity::Error,
                run.started_at,
            )?,
        ))
    }

    /// One newest-first page of an import-run history plus the total count and
    /// the average duration over all finished runs.
    pub fn imports_page(
        &self,
        id: DataSourceId,
        offset: usize,
        limit: usize,
    ) -> Result<ImportRunPage, DomainError> {
        self.import_run_repository
            .list_page_by_data_source(id, offset, limit)
    }
}

/// UTC half-open windows for every local calendar month from January up to and
/// including the month containing `now`, in the source's timezone. The "full
/// current year coverage" badge then checks one cheap presence probe per window
/// instead of aggregating the source's whole current-year history.
fn current_year_month_windows(
    timezone: &str,
    now: DateTime<Utc>,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    let tz: Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    let local = now.with_timezone(&tz);
    let year = local.year();
    let current_month = local.month() as u8;
    (1..=current_month)
        .map(|month| {
            let (end_year, end_month) = if month == 12 {
                (year + 1, 1)
            } else {
                (year, month + 1)
            };
            let start = tz
                .with_ymd_and_hms(year, month as u32, 1, 0, 0, 0)
                .unwrap()
                .with_timezone(&Utc);
            let end = tz
                .with_ymd_and_hms(end_year, end_month as u32, 1, 0, 0, 0)
                .unwrap()
                .with_timezone(&Utc);
            (start, end)
        })
        .collect()
}

/// The end of the local calendar month containing `now`, in UTC: the instant at
/// which a stored "full current year coverage" answer stops covering the months
/// the badge talks about.
fn end_of_local_month(timezone: &str, now: DateTime<Utc>) -> DateTime<Utc> {
    let tz: Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    let local = now.with_timezone(&tz);
    let (end_year, end_month) = if local.month() == 12 {
        (local.year() + 1, 1)
    } else {
        (local.year(), local.month() + 1)
    };
    tz.with_ymd_and_hms(end_year, end_month, 1, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc)
}

impl DataSourceAnalyticsServicePort for DataSourceAnalyticsService {
    fn overview(&self) -> Result<Vec<DataSourceOverview>, DomainError> {
        self.overview()
    }

    fn detail(&self, id: DataSourceId) -> Result<DataSourceDetail, DomainError> {
        self.detail(id)
    }

    fn stations(&self, id: DataSourceId) -> Result<DataSourceStations, DomainError> {
        self.stations(id)
    }

    fn last_import(&self, id: DataSourceId) -> Result<Option<DataSourceLastImport>, DomainError> {
        self.last_import(id)
    }

    fn imports_page(
        &self,
        id: DataSourceId,
        offset: usize,
        limit: usize,
    ) -> Result<ImportRunPage, DomainError> {
        self.imports_page(id, offset, limit)
    }
}

impl DataSourceAnalyticsReadModelPort for DataSourceAnalyticsService {
    fn preload(&self, id: DataSourceId, run_id: Uuid) -> Result<(), DomainError> {
        // Idempotent per run: a second call for the same finalized run is a
        // no-op, so a retried finalize step never recomputes the aggregates. A
        // row the fallback stored while the run was still RUNNING is not
        // final, so it is recomputed here.
        if let Some(existing) = self.snapshot_store.find(id)?
            && existing.is_current()
            && existing.is_finalized_from(run_id)
        {
            return Ok(());
        }
        let data_source = self.require_data_source(id)?;
        self.compute_and_store(&data_source, Utc::now())?;
        Ok(())
    }

    fn invalidate(&self, id: DataSourceId) -> Result<(), DomainError> {
        self.snapshot_store.mark_stale(id)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use chrono::{DateTime, Datelike, Duration, Utc};
    use uuid::Uuid;

    use super::{
        DataSourceAnalyticsService, DataSourceAnalyticsServicePort, current_year_month_windows,
        end_of_local_month,
    };
    use crate::core::domain::channels::channel::{Channel, value_objects as channel_vo};
    use crate::core::domain::channels::repository_port::ChannelRepository;
    use crate::core::domain::counting_stations::counting_station::CountingStation;
    use crate::core::domain::counting_stations::counting_station::value_objects as station_vo;
    use crate::core::domain::counting_stations::repository_port::CountingStationRepository;
    use crate::core::domain::data_source::data_source::DataSource;
    use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
    use crate::core::domain::data_source::import_run::DataImportRun;
    use crate::core::domain::data_source::import_run::ImportRunStatus;
    use crate::core::domain::data_source::import_run_port::DataImportRunRepository;
    use crate::core::domain::data_source::provider_message::ProviderMessageSeverity;
    use crate::core::domain::data_source::provider_message_port::ProviderMessageStore;
    use crate::core::domain::data_source::repository_port::DataSourceRepository;
    use crate::core::domain::data_source_analytics::{
        DataSourceAnalyticsReadModelPort, DataSourceAnalyticsSnapshot,
        DataSourceAnalyticsSnapshotStore,
    };
    use crate::core::domain::error::DomainError;
    use crate::core::domain::measurements::measurement::Measurement;
    use crate::core::domain::measurements::measurement::value_objects as measurement_vo;
    use crate::core::domain::measurements::repository_port::{
        ChannelFirst, ChannelLatest, MeasurementRepository, MonthTotal,
    };

    // -- In-memory repositories ------------------------------------------------

    #[derive(Default)]
    struct MemoryDataSourceRepository {
        data_sources: Mutex<Vec<DataSource>>,
    }

    impl DataSourceRepository for MemoryDataSourceRepository {
        fn upsert(&self, data_source: DataSource) -> Result<(), DomainError> {
            self.data_sources.lock().unwrap().push(data_source);
            Ok(())
        }

        fn find_by_id(&self, id: DataSourceId) -> Result<Option<DataSource>, DomainError> {
            Ok(self
                .data_sources
                .lock()
                .unwrap()
                .iter()
                .find(|data_source| data_source.id == id)
                .cloned())
        }

        fn find_all(&self) -> Result<Vec<DataSource>, DomainError> {
            Ok(self.data_sources.lock().unwrap().clone())
        }

        fn delete(&self, _id: DataSourceId) -> Result<(), DomainError> {
            Ok(())
        }

        fn update_imported_until(
            &self,
            _id: DataSourceId,
            _timestamp: DateTime<Utc>,
        ) -> Result<(), DomainError> {
            Ok(())
        }

        fn clear_imported_until(&self, _id: DataSourceId) -> Result<(), DomainError> {
            Ok(())
        }

        fn update_last_updated(
            &self,
            _id: DataSourceId,
            _timestamp: DateTime<Utc>,
        ) -> Result<(), DomainError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct MemoryCountingStationRepository {
        stations: Mutex<Vec<CountingStation>>,
        /// How often `find_by_data_source_id` was called: the fallback path must
        /// compute exactly once, and a served snapshot must not list stations.
        find_calls: std::sync::atomic::AtomicUsize,
    }

    impl MemoryCountingStationRepository {
        fn find_calls(&self) -> usize {
            self.find_calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl CountingStationRepository for MemoryCountingStationRepository {
        fn save(&self, station: CountingStation) -> Result<(), DomainError> {
            self.stations.lock().unwrap().push(station);
            Ok(())
        }

        fn find_by_id(&self, id: station_vo::Id) -> Result<CountingStation, DomainError> {
            self.stations
                .lock()
                .unwrap()
                .iter()
                .find(|station| station.id == id)
                .cloned()
                .ok_or(DomainError::NotFound(id.0))
        }

        fn find_all(&self) -> Result<Vec<CountingStation>, DomainError> {
            Ok(self.stations.lock().unwrap().clone())
        }

        fn find_by_data_source_id(
            &self,
            data_source_id: station_vo::DataSourceId,
        ) -> Result<Vec<CountingStation>, DomainError> {
            self.find_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self
                .stations
                .lock()
                .unwrap()
                .iter()
                .filter(|station| station.data_source_id == Some(data_source_id))
                .cloned()
                .collect())
        }

        fn find_by_external_datasource_id(
            &self,
            _external_id: station_vo::ExternalDatasourceId,
        ) -> Result<Option<CountingStation>, DomainError> {
            Ok(None)
        }

        fn find_filtered(&self, _name: Option<&str>) -> Result<Vec<CountingStation>, DomainError> {
            self.find_all()
        }

        fn update(&self, _station: CountingStation) -> Result<(), DomainError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct MemoryChannelRepository {
        channels: Mutex<Vec<Channel>>,
        /// The data source a channel belongs to (through its station). The mock
        /// stores an explicit mapping so `channel_ids_by_data_source_id` works.
        station_source: Mutex<HashMap<Uuid, Uuid>>,
    }

    impl MemoryChannelRepository {
        fn set_station_source(&self, station_id: Uuid, data_source_id: Uuid) {
            self.station_source
                .lock()
                .unwrap()
                .insert(station_id, data_source_id);
        }
    }

    impl ChannelRepository for MemoryChannelRepository {
        fn save(&self, channel: Channel) -> Result<(), DomainError> {
            self.channels.lock().unwrap().push(channel);
            Ok(())
        }

        fn update(&self, channel: Channel) -> Result<(), DomainError> {
            let mut channels = self.channels.lock().unwrap();
            if let Some(existing) = channels.iter_mut().find(|c| c.id == channel.id) {
                *existing = channel;
            }
            Ok(())
        }

        fn find_by_id(&self, id: channel_vo::Id) -> Result<Channel, DomainError> {
            self.channels
                .lock()
                .unwrap()
                .iter()
                .find(|channel| channel.id == id)
                .cloned()
                .ok_or(DomainError::NotFound(id.0))
        }

        fn find_all(&self) -> Result<Vec<Channel>, DomainError> {
            Ok(self.channels.lock().unwrap().clone())
        }

        fn find_by_counting_station_id(
            &self,
            station_id: channel_vo::CountingStationId,
        ) -> Result<Vec<Channel>, DomainError> {
            Ok(self
                .channels
                .lock()
                .unwrap()
                .iter()
                .filter(|channel| channel.counting_station_id == station_id)
                .cloned()
                .collect())
        }

        fn find_by_external_datasource_id(
            &self,
            _external_id: channel_vo::ExternalDatasourceId,
        ) -> Result<Option<Channel>, DomainError> {
            Ok(None)
        }

        fn find_filtered(
            &self,
            counting_station_id: Option<channel_vo::CountingStationId>,
            _name: Option<&str>,
        ) -> Result<Vec<Channel>, DomainError> {
            Ok(match counting_station_id {
                Some(station_id) => self.find_by_counting_station_id(station_id)?,
                None => self.find_all()?,
            })
        }

        fn channel_ids_by_data_source_id(
            &self,
            data_source_id: station_vo::DataSourceId,
        ) -> Result<Vec<channel_vo::Id>, DomainError> {
            let station_source = self.station_source.lock().unwrap();
            Ok(self
                .channels
                .lock()
                .unwrap()
                .iter()
                .filter(|channel| {
                    station_source
                        .get(&channel.counting_station_id.0)
                        .is_some_and(|source| *source == data_source_id.0)
                })
                .map(|channel| channel.id)
                .collect())
        }
    }

    #[derive(Default)]
    struct MemoryMeasurementRepository {
        first: Mutex<Vec<ChannelFirst>>,
        latest: Mutex<Vec<ChannelLatest>>,
        /// One boolean per calendar-month window of the current year the detail
        /// service asks about (index 0 = January). Drives the coverage badge.
        windows_present: Mutex<Vec<bool>>,
    }

    impl MeasurementRepository for MemoryMeasurementRepository {
        fn save(&self, _measurement: Measurement) -> Result<(), DomainError> {
            Ok(())
        }

        fn save_batch(&self, _measurements: Vec<Measurement>) -> Result<u64, DomainError> {
            Ok(0)
        }

        fn find_by_id(&self, _id: measurement_vo::Id) -> Result<Measurement, DomainError> {
            Err(DomainError::NotFound(Uuid::new_v4()))
        }

        fn find_by_channel_id(
            &self,
            _channel_id: measurement_vo::ChannelId,
        ) -> Result<Vec<Measurement>, DomainError> {
            Ok(Vec::new())
        }

        fn find_page(
            &self,
            _channel_id: Option<measurement_vo::ChannelId>,
            _offset: usize,
            _limit: usize,
        ) -> Result<Vec<Measurement>, DomainError> {
            Ok(Vec::new())
        }

        fn sum(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<i64, DomainError> {
            Ok(0)
        }

        fn sum_buckets(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _granularity: crate::core::domain::measurements::repository_port::BucketGranularity,
            _origin: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<crate::core::domain::measurements::repository_port::TimeBucket>, DomainError>
        {
            Ok(Vec::new())
        }

        fn sum_buckets_by_channel(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _granularity: crate::core::domain::measurements::repository_port::BucketGranularity,
            _origin: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::ChannelBucket>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn sum_weekdays(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::WeekdayTotal>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn sum_hours(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<crate::core::domain::measurements::repository_port::HourTotal>, DomainError>
        {
            Ok(Vec::new())
        }

        fn sum_hours_by_channel(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::ChannelHourTotal>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn sum_by_channel(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::ChannelTotal>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn sum_by_month(
            &self,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<MonthTotal>, DomainError> {
            Ok(Vec::new())
        }

        fn earliest_by_channel(
            &self,
            _channel_ids: &[measurement_vo::ChannelId],
        ) -> Result<Vec<ChannelFirst>, DomainError> {
            Ok(self.first.lock().unwrap().clone())
        }

        fn latest_by_channel(
            &self,
            _channel_ids: &[measurement_vo::ChannelId],
        ) -> Result<Vec<ChannelLatest>, DomainError> {
            Ok(self.latest.lock().unwrap().clone())
        }

        fn has_measurements_in_windows(
            &self,
            _data_source_id: station_vo::DataSourceId,
            windows: &[(DateTime<Utc>, DateTime<Utc>)],
        ) -> Result<Vec<bool>, DomainError> {
            let stored = self.windows_present.lock().unwrap();
            Ok(windows
                .iter()
                .enumerate()
                .map(|(index, _window)| stored.get(index).copied().unwrap_or(false))
                .collect())
        }
    }

    #[derive(Default)]
    struct MemoryImportRunRepository {
        runs: Mutex<Vec<DataImportRun>>,
    }

    impl DataImportRunRepository for MemoryImportRunRepository {
        fn insert(&self, run: &DataImportRun) -> Result<(), DomainError> {
            self.runs.lock().unwrap().push(run.clone());
            Ok(())
        }

        fn finish(&self, _id: Uuid, _finished_at: DateTime<Utc>) -> Result<(), DomainError> {
            Ok(())
        }

        fn fail(
            &self,
            _id: Uuid,
            _finished_at: DateTime<Utc>,
            _message: &str,
        ) -> Result<(), DomainError> {
            Ok(())
        }

        fn latest_by_data_source(
            &self,
            data_source_id: DataSourceId,
        ) -> Result<Option<DataImportRun>, DomainError> {
            Ok(self
                .runs
                .lock()
                .unwrap()
                .iter()
                .filter(|run| run.data_source_id == data_source_id)
                .max_by_key(|run| run.started_at)
                .cloned())
        }

        fn list_by_data_source(
            &self,
            data_source_id: DataSourceId,
        ) -> Result<Vec<DataImportRun>, DomainError> {
            let mut runs: Vec<DataImportRun> = self
                .runs
                .lock()
                .unwrap()
                .iter()
                .filter(|run| run.data_source_id == data_source_id)
                .cloned()
                .collect();
            runs.sort_by(|left, right| {
                right
                    .started_at
                    .cmp(&left.started_at)
                    .then_with(|| right.id.cmp(&left.id))
            });
            Ok(runs)
        }

        fn finalize_orphaned_running(
            &self,
            _older_than: DateTime<Utc>,
        ) -> Result<u64, DomainError> {
            // The analytics service never owns runs; nothing to reap here.
            Ok(0)
        }
    }

    #[derive(Default)]
    struct MemoryProviderMessageStore {
        warnings_since: Mutex<i64>,
        errors_since: Mutex<i64>,
    }

    impl ProviderMessageStore for MemoryProviderMessageStore {
        fn record(
            &self,
            _data_source_id: DataSourceId,
            _severity: ProviderMessageSeverity,
            _message: &str,
        ) -> Result<(), DomainError> {
            Ok(())
        }

        fn find_by_data_source(
            &self,
            _data_source_id: DataSourceId,
        ) -> Result<
            Vec<crate::core::domain::data_source::provider_message::ProviderMessage>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn count_since(
            &self,
            _data_source_id: DataSourceId,
            severity: ProviderMessageSeverity,
            _since: DateTime<Utc>,
        ) -> Result<i64, DomainError> {
            Ok(match severity {
                ProviderMessageSeverity::Warning => *self.warnings_since.lock().unwrap(),
                ProviderMessageSeverity::Error => *self.errors_since.lock().unwrap(),
                _ => 0,
            })
        }
    }

    /// In-memory snapshot store double. It counts writes so a test can prove the
    /// fallback stores once and the second read reuses the row.
    #[derive(Default)]
    struct MemorySnapshotStore {
        snapshots: Mutex<HashMap<Uuid, DataSourceAnalyticsSnapshot>>,
        upserts: Mutex<usize>,
        fail_upsert: bool,
    }

    impl MemorySnapshotStore {
        fn fail_upsert() -> Self {
            Self {
                fail_upsert: true,
                ..Self::default()
            }
        }

        fn snapshot(&self, id: Uuid) -> Option<DataSourceAnalyticsSnapshot> {
            self.snapshots.lock().unwrap().get(&id).cloned()
        }

        fn upserts(&self) -> usize {
            *self.upserts.lock().unwrap()
        }
    }

    impl DataSourceAnalyticsSnapshotStore for MemorySnapshotStore {
        fn find(
            &self,
            id: DataSourceId,
        ) -> Result<Option<DataSourceAnalyticsSnapshot>, DomainError> {
            Ok(self.snapshots.lock().unwrap().get(&id.0).cloned())
        }

        fn upsert(&self, snapshot: &DataSourceAnalyticsSnapshot) -> Result<(), DomainError> {
            if self.fail_upsert {
                return Err(DomainError::Database("upsert failed".to_string()));
            }
            *self.upserts.lock().unwrap() += 1;
            self.snapshots
                .lock()
                .unwrap()
                .insert(snapshot.data_source_id.0, snapshot.clone());
            Ok(())
        }

        fn mark_stale(&self, id: DataSourceId) -> Result<(), DomainError> {
            if let Some(snapshot) = self.snapshots.lock().unwrap().get_mut(&id.0) {
                snapshot.stale = true;
            }
            Ok(())
        }
    }

    // -- Helpers ---------------------------------------------------------------

    fn source(_id: u128, name: &str) -> DataSource {
        DataSource::new(name.to_string(), "provider".to_string())
    }

    fn station(source_id: Uuid, id: u128, name: &str) -> CountingStation {
        CountingStation {
            id: station_vo::Id(Uuid::from_u128(id)),
            name: station_vo::Name(name.to_string()),
            description: station_vo::Description("desc".to_string()),
            external_datasource_id: None,
            data_source_id: Some(station_vo::DataSourceId(source_id)),
            coordinates: Some(station_vo::GeoCoordinates {
                latitude: 51.9,
                longitude: 7.6,
            }),
            timezone: station_vo::Timezone("Europe/Berlin".to_string()),
            image_asset_id: None,
            image_sha256: None,
            status: station_vo::Status::Active,
        }
    }

    fn channel(id: u128, station_id: Uuid) -> Channel {
        Channel {
            id: channel_vo::Id(Uuid::from_u128(id)),
            counting_station_id: channel_vo::CountingStationId(station_id),
            name: channel_vo::Name("channel".to_string()),
            description: channel_vo::Description("desc".to_string()),
            external_datasource_id: None,
        }
    }

    fn service(
        data_sources: MemoryDataSourceRepository,
        stations: MemoryCountingStationRepository,
        channels: MemoryChannelRepository,
        measurements: MemoryMeasurementRepository,
        runs: MemoryImportRunRepository,
        messages: MemoryProviderMessageStore,
    ) -> DataSourceAnalyticsService {
        service_with_store(
            data_sources,
            stations,
            channels,
            measurements,
            runs,
            messages,
            MemorySnapshotStore::default(),
        )
    }

    /// A service wired to an explicit snapshot store, so a test can inspect what
    /// the read model contains (and whether a read recomputed it).
    #[allow(clippy::too_many_arguments)]
    fn service_with_store(
        data_sources: MemoryDataSourceRepository,
        stations: MemoryCountingStationRepository,
        channels: MemoryChannelRepository,
        measurements: MemoryMeasurementRepository,
        runs: MemoryImportRunRepository,
        messages: MemoryProviderMessageStore,
        store: MemorySnapshotStore,
    ) -> DataSourceAnalyticsService {
        DataSourceAnalyticsService::new(
            Arc::new(data_sources),
            Arc::new(stations),
            Arc::new(channels),
            Arc::new(measurements),
            Arc::new(runs),
            Arc::new(messages),
            Arc::new(store),
        )
    }

    // -- Tests -----------------------------------------------------------------

    #[test]
    fn overview_reports_counts_and_last_update_per_source() {
        let data_sources = MemoryDataSourceRepository::default();
        let source_id = {
            let mut ds = source(1, "Münster");
            ds.last_updated_at = Some(
                DateTime::parse_from_rfc3339("2024-06-01T12:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc),
            );
            data_sources.upsert(ds.clone()).unwrap();
            ds.id.0
        };
        let stations = MemoryCountingStationRepository::default();
        stations.save(station(source_id, 0x10, "A")).unwrap();
        stations.save(station(source_id, 0x11, "B")).unwrap();
        let channels = MemoryChannelRepository::default();
        channels.set_station_source(Uuid::from_u128(0x10), source_id);
        channels.set_station_source(Uuid::from_u128(0x11), source_id);
        channels.save(channel(0x20, Uuid::from_u128(0x10))).unwrap();
        channels.save(channel(0x21, Uuid::from_u128(0x10))).unwrap();
        channels.save(channel(0x22, Uuid::from_u128(0x11))).unwrap();

        let service = service(
            data_sources,
            stations,
            channels,
            MemoryMeasurementRepository::default(),
            MemoryImportRunRepository::default(),
            MemoryProviderMessageStore::default(),
        );

        let overview = service.overview().unwrap();
        assert_eq!(overview.len(), 1);
        assert_eq!(overview[0].name, "Münster");
        assert_eq!(overview[0].station_count, 2);
        assert_eq!(overview[0].channel_count, 3);
        assert!(overview[0].last_updated_at.is_some());
    }

    #[test]
    fn detail_derives_first_last_and_real_time_badge() {
        let data_sources = MemoryDataSourceRepository::default();
        // First/last data come from the persisted per-source measurement bounds
        // (maintained by the import flow), not from scanning the history.
        let now = Utc::now();
        let mut ds = source(1, "Münster");
        ds.first_measurement_at = Some(now - Duration::days(600));
        ds.last_measurement_at = Some(now - Duration::hours(1));
        let source_id = ds.id.0;
        data_sources.upsert(ds.clone()).unwrap();

        let stations = MemoryCountingStationRepository::default();
        stations.save(station(source_id, 0x10, "A")).unwrap();
        let channels = MemoryChannelRepository::default();
        channels.set_station_source(Uuid::from_u128(0x10), source_id);
        channels.save(channel(0x20, Uuid::from_u128(0x10))).unwrap();

        // Every elapsed month of the current year is present in the store.
        let elapsed = now.with_timezone(&chrono_tz::Europe::Berlin).month() as usize;
        let measurements = MemoryMeasurementRepository::default();
        measurements
            .windows_present
            .lock()
            .unwrap()
            .extend(std::iter::repeat_n(true, elapsed));

        let service = service(
            data_sources,
            stations,
            channels,
            measurements,
            MemoryImportRunRepository::default(),
            MemoryProviderMessageStore::default(),
        );

        let detail = service.detail(ds.id).unwrap();
        assert_eq!(detail.station_count, 1);
        assert_eq!(detail.channel_count, 1);
        assert_eq!(detail.first_data_at, Some(now - Duration::days(600)));
        assert_eq!(detail.last_data_at, Some(now - Duration::hours(1)));
        assert!(detail.has_historical);
        assert!(detail.has_real_time);
        assert_eq!(detail.has_full_current_year, Some(true));
        assert!(detail.last_import.is_none());
    }

    #[test]
    fn detail_reports_last_import_facts_and_counters() {
        let data_sources = MemoryDataSourceRepository::default();
        let ds = source(1, "Münster");
        data_sources.upsert(ds.clone()).unwrap();

        let started = DateTime::parse_from_rfc3339("2024-06-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let runs = MemoryImportRunRepository::default();
        let mut run = DataImportRun::start(Uuid::new_v4(), ds.id, None, started);
        run.finished_at = Some(started + Duration::minutes(5));
        run.status = crate::core::domain::data_source::import_run::ImportRunStatus::Failed;
        run.failure_message = Some("provider unreachable".to_string());
        runs.insert(&run).unwrap();

        let messages = MemoryProviderMessageStore::default();
        *messages.warnings_since.lock().unwrap() = 2;
        *messages.errors_since.lock().unwrap() = 1;

        let service = service(
            data_sources,
            MemoryCountingStationRepository::default(),
            MemoryChannelRepository::default(),
            MemoryMeasurementRepository::default(),
            runs,
            messages,
        );

        let detail = service.detail(ds.id).unwrap();
        let last_import = detail.last_import.unwrap();
        assert_eq!(last_import.status, ImportRunStatus::Failed);
        assert_eq!(
            last_import.failure_message.as_deref(),
            Some("provider unreachable")
        );
        assert_eq!(detail.last_import_warnings, 2);
        assert_eq!(detail.last_import_errors, 1);
    }

    #[test]
    fn imports_lists_the_run_history_via_the_repository() {
        let data_sources = MemoryDataSourceRepository::default();
        let ds = source(1, "Münster");
        data_sources.upsert(ds.clone()).unwrap();

        let earlier = DateTime::parse_from_rfc3339("2024-06-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let later = DateTime::parse_from_rfc3339("2024-06-02T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let runs = MemoryImportRunRepository::default();
        runs.insert(&DataImportRun::start(Uuid::new_v4(), ds.id, None, earlier))
            .unwrap();
        let latest = DataImportRun::start(Uuid::new_v4(), ds.id, None, later);
        runs.insert(&latest).unwrap();

        let service = service(
            data_sources,
            MemoryCountingStationRepository::default(),
            MemoryChannelRepository::default(),
            MemoryMeasurementRepository::default(),
            runs,
            MemoryProviderMessageStore::default(),
        );

        // The inherent method (used by the BFF handler) and the port method
        // (used through the trait object) both resolve the full run history in
        // newest-first order.
        let imports = service.imports_page(ds.id, 0, 50).unwrap();
        assert_eq!(imports.total, 2);
        assert_eq!(imports.items.len(), 2);
        assert_eq!(imports.items[0].id, latest.id);
        assert_eq!(imports.items[1].started_at, earlier);

        let via_port =
            DataSourceAnalyticsServicePort::imports_page(&service, ds.id, 0, 50).unwrap();
        assert_eq!(via_port.total, 2);
        assert_eq!(via_port.items[0].id, latest.id);
    }

    #[test]
    fn imports_page_slices_the_history_and_averages_finished_runs() {
        let data_sources = MemoryDataSourceRepository::default();
        let ds = source(1, "Münster");
        data_sources.upsert(ds.clone()).unwrap();

        let base = DateTime::parse_from_rfc3339("2024-06-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let runs = MemoryImportRunRepository::default();

        let mut finished = Vec::new();
        for (step, duration_seconds) in [(1, 10), (2, 20), (3, 30)] {
            let started_at = base + Duration::minutes(step);
            let mut run = DataImportRun::start(Uuid::new_v4(), ds.id, None, started_at);
            run.status = ImportRunStatus::Finished;
            run.finished_at = Some(started_at + Duration::seconds(duration_seconds));
            runs.insert(&run).unwrap();
            finished.push(run.id);
        }

        let failed_started_at = base + Duration::minutes(4);
        let mut failed = DataImportRun::start(Uuid::new_v4(), ds.id, None, failed_started_at);
        failed.status = ImportRunStatus::Failed;
        failed.finished_at = Some(failed_started_at + Duration::seconds(5));
        failed.failure_message = Some("provider unreachable".to_string());
        runs.insert(&failed).unwrap();

        let service = service(
            data_sources,
            MemoryCountingStationRepository::default(),
            MemoryChannelRepository::default(),
            MemoryMeasurementRepository::default(),
            runs,
            MemoryProviderMessageStore::default(),
        );

        let first_page = service.imports_page(ds.id, 0, 2).unwrap();
        assert_eq!(first_page.total, 4);
        assert_eq!(first_page.items.len(), 2);
        assert_eq!(first_page.items[0].id, failed.id, "newest run first");
        assert_eq!(first_page.items[1].id, finished[2]);
        assert_eq!(first_page.average_duration_seconds, Some(20));

        let second_page = service.imports_page(ds.id, 2, 2).unwrap();
        assert_eq!(second_page.total, 4);
        assert_eq!(second_page.items.len(), 2);
        assert_eq!(second_page.items[0].id, finished[1]);
        assert_eq!(second_page.items[1].id, finished[0]);
        assert_eq!(second_page.average_duration_seconds, Some(20));

        let beyond_end = service.imports_page(ds.id, 10, 2).unwrap();
        assert_eq!(beyond_end.total, 4);
        assert!(beyond_end.items.is_empty());
        assert_eq!(beyond_end.average_duration_seconds, Some(20));

        let via_port = DataSourceAnalyticsServicePort::imports_page(&service, ds.id, 0, 2).unwrap();
        assert_eq!(via_port.total, 4);
        assert_eq!(via_port.items.len(), 2);
    }

    #[test]
    fn detail_unknown_source_is_not_found() {
        let service = service(
            MemoryDataSourceRepository::default(),
            MemoryCountingStationRepository::default(),
            MemoryChannelRepository::default(),
            MemoryMeasurementRepository::default(),
            MemoryImportRunRepository::default(),
            MemoryProviderMessageStore::default(),
        );
        assert!(matches!(
            service.detail(DataSourceId(Uuid::from_u128(0x99))),
            Err(DomainError::NotFound(_))
        ));
    }

    #[test]
    fn current_year_windows_cover_every_elapsed_month() {
        let now = Utc::now();
        let windows = current_year_month_windows("Europe/Berlin", now);
        let elapsed = now.with_timezone(&chrono_tz::Europe::Berlin).month() as usize;
        assert_eq!(windows.len(), elapsed);
        // Windows are contiguous, start at January and end after `now`.
        for pair in windows.windows(2) {
            assert_eq!(pair[0].1, pair[1].0);
        }
        assert!(!windows.is_empty());
        let last_end = windows.last().map(|window| window.1).unwrap();
        assert!(now < last_end);
    }

    #[test]
    fn detail_reports_no_full_year_coverage_when_a_month_has_no_data() {
        let data_sources = MemoryDataSourceRepository::default();
        let ds = source(2, "Hamburg");
        let source_id = ds.id.0;
        data_sources.upsert(ds.clone()).unwrap();

        let stations = MemoryCountingStationRepository::default();
        stations.save(station(source_id, 0x30, "A")).unwrap();
        let channels = MemoryChannelRepository::default();
        channels.set_station_source(Uuid::from_u128(0x30), source_id);
        channels.save(channel(0x40, Uuid::from_u128(0x30))).unwrap();

        let now = Utc::now();
        let elapsed = now.with_timezone(&chrono_tz::Europe::Berlin).month() as usize;
        let measurements = MemoryMeasurementRepository::default();
        // January has no data, so not every elapsed month is covered.
        let mut presence = vec![true; elapsed];
        if elapsed > 0 {
            presence[0] = false;
        }
        measurements
            .windows_present
            .lock()
            .unwrap()
            .extend(presence);

        let service = service(
            data_sources,
            stations,
            channels,
            measurements,
            MemoryImportRunRepository::default(),
            MemoryProviderMessageStore::default(),
        );

        let detail = service.detail(ds.id).unwrap();
        assert_eq!(
            detail.has_full_current_year,
            Some(false),
            "a checked month gap is a genuine negative, not an unchecked one"
        );
    }

    #[test]
    fn default_update_measurement_bounds_is_a_no_op() {
        // `MemoryDataSourceRepository` does not override `update_measurement_bounds`,
        // so this exercises the trait's default no-op (the Postgres adapter and
        // the update-service test double provide the real behaviour).
        let data_sources = MemoryDataSourceRepository::default();
        let ds = source(1, "Münster");
        data_sources.upsert(ds.clone()).unwrap();

        assert!(
            data_sources
                .update_measurement_bounds(ds.id, Some(Utc::now()), None)
                .is_ok()
        );
        // The default leaves the stored data source untouched.
        let stored = data_sources.find_by_id(ds.id).unwrap().unwrap();
        assert_eq!(stored.first_measurement_at, None);
        assert_eq!(stored.last_measurement_at, None);
    }

    // -- Read model (issue #67) ------------------------------------------------

    /// Everything a read-model test needs: a populated source, a finished run
    /// and handles to the doubles that record what the service touched.
    struct ReadModelFixture {
        service: DataSourceAnalyticsService,
        store: Arc<MemorySnapshotStore>,
        stations: Arc<MemoryCountingStationRepository>,
        data_source_id: DataSourceId,
        run_id: Uuid,
    }

    fn read_model_fixture() -> ReadModelFixture {
        let now = Utc::now();
        let data_sources = MemoryDataSourceRepository::default();
        let mut ds = source(1, "Münster");
        ds.first_measurement_at = Some(now - Duration::days(600));
        ds.last_measurement_at = Some(now - Duration::hours(2));
        let data_source_id = ds.id;
        data_sources.upsert(ds.clone()).unwrap();

        let stations = Arc::new(MemoryCountingStationRepository::default());
        stations.save(station(ds.id.0, 0x10, "A")).unwrap();
        stations.save(station(ds.id.0, 0x11, "B")).unwrap();

        let channels = MemoryChannelRepository::default();
        channels.set_station_source(Uuid::from_u128(0x10), ds.id.0);
        channels.set_station_source(Uuid::from_u128(0x11), ds.id.0);
        channels.save(channel(0x20, Uuid::from_u128(0x10))).unwrap();
        channels.save(channel(0x21, Uuid::from_u128(0x11))).unwrap();

        let elapsed = now.with_timezone(&chrono_tz::Europe::Berlin).month() as usize;
        let measurements = MemoryMeasurementRepository::default();
        measurements
            .windows_present
            .lock()
            .unwrap()
            .extend(std::iter::repeat_n(true, elapsed));

        let messages = MemoryProviderMessageStore::default();
        *messages.warnings_since.lock().unwrap() = 3;
        *messages.errors_since.lock().unwrap() = 2;

        let runs = MemoryImportRunRepository::default();
        let started_at = now - Duration::minutes(30);
        let mut run = DataImportRun::start(Uuid::new_v4(), ds.id, None, started_at);
        run.status = ImportRunStatus::Finished;
        run.finished_at = Some(started_at + Duration::minutes(5));
        run.facts = crate::core::domain::data_source::import_run::ImportRunFacts {
            added_measurements: 10,
            added_stations: 2,
            warning_count: 3,
            error_count: 2,
        };
        runs.insert(&run).unwrap();

        let store = Arc::new(MemorySnapshotStore::default());
        let service = DataSourceAnalyticsService::new(
            Arc::new(data_sources),
            stations.clone(),
            Arc::new(channels),
            Arc::new(measurements),
            Arc::new(runs),
            Arc::new(messages),
            store.clone(),
        );
        ReadModelFixture {
            service,
            store,
            stations,
            data_source_id,
            run_id: run.id,
        }
    }

    /// Every field of the payload except the computation time (which is `now`
    /// for the fallback and the stored instant for a served row).
    fn assert_same_payload(
        on_demand: &crate::core::domain::data_source_analytics::DataSourceDetail,
        stored: &crate::core::domain::data_source_analytics::DataSourceDetail,
    ) {
        assert_eq!(on_demand.data_source.id, stored.data_source.id);
        assert_eq!(on_demand.station_count, stored.station_count);
        assert_eq!(on_demand.channel_count, stored.channel_count);
        assert_eq!(on_demand.first_data_at, stored.first_data_at);
        assert_eq!(on_demand.last_data_at, stored.last_data_at);
        assert_eq!(on_demand.has_historical, stored.has_historical);
        assert_eq!(on_demand.has_real_time, stored.has_real_time);
        assert_eq!(
            on_demand.has_full_current_year,
            stored.has_full_current_year
        );
        assert_eq!(
            on_demand.last_import.as_ref().map(|run| run.id),
            stored.last_import.as_ref().map(|run| run.id)
        );
        assert_eq!(on_demand.last_import_warnings, stored.last_import_warnings);
        assert_eq!(on_demand.last_import_errors, stored.last_import_errors);
    }

    #[test]
    fn the_stored_snapshot_serves_the_same_numbers_as_the_on_demand_path() {
        let fixture = read_model_fixture();

        // First read: no row yet, so the service computes and stores it.
        let on_demand = fixture.service.detail(fixture.data_source_id).unwrap();
        assert_eq!(fixture.store.upserts(), 1, "the fallback stores the row");
        let stored_row = fixture
            .store
            .snapshot(fixture.data_source_id.0)
            .expect("the fallback stored a row");
        assert!(stored_row.is_finalized_from(fixture.run_id));

        // Second read: served from the stored row, without touching the
        // station/channel/measurement repositories again.
        let stored = fixture.service.detail(fixture.data_source_id).unwrap();
        assert_same_payload(&on_demand, &stored);
        assert_eq!(fixture.store.upserts(), 1, "a served row is not rewritten");
        assert_eq!(
            fixture.stations.find_calls(),
            1,
            "the stored path must not list the stations again"
        );
        assert_eq!(on_demand.station_count, 2);
        assert_eq!(on_demand.channel_count, 2);
        assert_eq!(on_demand.last_import_warnings, 3);
        assert_eq!(on_demand.last_import_errors, 2);
        assert_eq!(on_demand.has_full_current_year, Some(true));
    }

    #[test]
    fn a_stale_row_is_recomputed_and_replaces_the_snapshot() {
        let fixture = read_model_fixture();
        fixture.service.detail(fixture.data_source_id).unwrap();
        assert_eq!(fixture.stations.find_calls(), 1);

        // A failed import invalidates the row without touching its numbers.
        DataSourceAnalyticsReadModelPort::invalidate(&fixture.service, fixture.data_source_id)
            .unwrap();
        let stale = fixture
            .store
            .snapshot(fixture.data_source_id.0)
            .expect("the row is kept");
        assert!(stale.stale, "the stored row is only marked stale");

        // The next read recomputes and stores a fresh row.
        let detail = fixture.service.detail(fixture.data_source_id).unwrap();
        assert_eq!(fixture.stations.find_calls(), 2);
        assert_eq!(fixture.store.upserts(), 2);
        assert!(
            !fixture
                .store
                .snapshot(fixture.data_source_id.0)
                .unwrap()
                .stale
        );
        assert_eq!(detail.station_count, 2);
    }

    #[test]
    fn a_failed_store_write_still_serves_the_computed_payload() {
        let store = Arc::new(MemorySnapshotStore::fail_upsert());
        let data_sources = MemoryDataSourceRepository::default();
        let ds = source(1, "Münster");
        data_sources.upsert(ds.clone()).unwrap();
        let stations = MemoryCountingStationRepository::default();
        stations.save(station(ds.id.0, 0x10, "A")).unwrap();
        let service = DataSourceAnalyticsService::new(
            Arc::new(data_sources),
            Arc::new(stations),
            Arc::new(MemoryChannelRepository::default()),
            Arc::new(MemoryMeasurementRepository::default()),
            Arc::new(MemoryImportRunRepository::default()),
            Arc::new(MemoryProviderMessageStore::default()),
            store,
        );

        let detail = service.detail(ds.id).unwrap();
        assert_eq!(detail.station_count, 1, "the numbers are still served");
    }

    #[test]
    fn preload_is_idempotent_per_run() {
        let fixture = read_model_fixture();
        DataSourceAnalyticsReadModelPort::preload(
            &fixture.service,
            fixture.data_source_id,
            fixture.run_id,
        )
        .unwrap();
        assert_eq!(fixture.store.upserts(), 1);
        assert!(
            fixture
                .store
                .snapshot(fixture.data_source_id.0)
                .unwrap()
                .is_finalized_from(fixture.run_id)
        );

        // A second call for the same finalized run must not recompute.
        DataSourceAnalyticsReadModelPort::preload(
            &fixture.service,
            fixture.data_source_id,
            fixture.run_id,
        )
        .unwrap();
        assert_eq!(fixture.store.upserts(), 1);
        assert_eq!(fixture.stations.find_calls(), 1);
    }

    #[test]
    fn preload_recomputes_a_row_stored_while_the_run_was_still_running() {
        let fixture = read_model_fixture();
        fixture.service.detail(fixture.data_source_id).unwrap();
        // The fallback read happened mid-run: the stored row carries the run in
        // its RUNNING state, so it is not the final numbers of that run.
        {
            let mut snapshots = fixture.store.snapshots.lock().unwrap();
            snapshots
                .get_mut(&fixture.data_source_id.0)
                .unwrap()
                .last_import
                .as_mut()
                .unwrap()
                .status = ImportRunStatus::Running;
        }

        DataSourceAnalyticsReadModelPort::preload(
            &fixture.service,
            fixture.data_source_id,
            fixture.run_id,
        )
        .unwrap();

        assert_eq!(fixture.store.upserts(), 2, "the row was recomputed");
        assert_eq!(
            fixture
                .store
                .snapshot(fixture.data_source_id.0)
                .unwrap()
                .last_import
                .unwrap()
                .status,
            ImportRunStatus::Finished
        );
    }

    #[test]
    fn stations_returns_the_name_and_rows_of_the_source() {
        let fixture = read_model_fixture();
        let slice = fixture.service.stations(fixture.data_source_id).unwrap();
        assert_eq!(slice.name, "Münster");
        assert_eq!(slice.data_source_id, fixture.data_source_id.0);
        assert_eq!(slice.stations.len(), 2);
    }

    #[test]
    fn stations_of_an_unknown_source_is_not_found() {
        let fixture = read_model_fixture();
        assert!(matches!(
            fixture
                .service
                .stations(DataSourceId(Uuid::from_u128(0x99))),
            Err(DomainError::NotFound(_))
        ));
    }

    #[test]
    fn last_import_reports_the_run_and_its_live_counters() {
        let fixture = read_model_fixture();
        let status = fixture
            .service
            .last_import(fixture.data_source_id)
            .unwrap()
            .expect("the fixture has a run");
        assert_eq!(status.run.id, fixture.run_id);
        assert_eq!(status.warnings, 3);
        assert_eq!(status.errors, 2);
        // The status endpoint does not need the stored aggregates at all.
        assert_eq!(fixture.stations.find_calls(), 0);
    }

    #[test]
    fn last_import_of_a_never_imported_source_is_none() {
        let data_sources = MemoryDataSourceRepository::default();
        let ds = source(1, "Münster");
        data_sources.upsert(ds.clone()).unwrap();
        let service = service(
            data_sources,
            MemoryCountingStationRepository::default(),
            MemoryChannelRepository::default(),
            MemoryMeasurementRepository::default(),
            MemoryImportRunRepository::default(),
            MemoryProviderMessageStore::default(),
        );
        assert!(service.last_import(ds.id).unwrap().is_none());
        assert!(matches!(
            service.last_import(DataSourceId(Uuid::from_u128(0x99))),
            Err(DomainError::NotFound(_))
        ));
    }

    #[test]
    fn the_month_end_of_the_coverage_claim_is_the_end_of_the_local_month() {
        let now = DateTime::parse_from_rfc3339("2026-12-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let until = end_of_local_month("Europe/Berlin", now);
        assert_eq!(
            until,
            DateTime::parse_from_rfc3339("2026-12-31T23:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            "December's coverage claim ends with the local year"
        );
    }
}
