//! Postgres-backed [`DataSourceAnalyticsSnapshotStore`] implementation.
//!
//! `data_source_analytics` holds one row per data source: the per-source
//! aggregates the detail page shows (issue #67) plus the import run they were
//! computed from, `computed_at` and the `stale` flag. The import job upserts it
//! after a successful run, a failed run only flips `stale`, and the detail read
//! is a primary-key lookup.
//!
//! Two writers can race: the job preloads the finalized run while the on-demand
//! fallback may still be computing a snapshot from the same run's earlier
//! state. The upsert is therefore ordered by `computed_at` (the newer
//! computation wins regardless of which write arrives last), and an
//! invalidation survives any write computed before it (`invalidated_at`).

use std::str::FromStr;

use uuid::Uuid;

use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
use crate::core::domain::data_source::import_run::{
    DataImportRun, ImportRunFacts, ImportRunStatus,
};
use crate::core::domain::data_source_analytics::DataSourceAnalyticsSnapshot;
use crate::core::domain::data_source_analytics::repository_port::DataSourceAnalyticsSnapshotStore;
use crate::core::domain::error::DomainError;

use super::pool::PgPool;

pub struct PostgresDataSourceAnalyticsRepository {
    pool: PgPool,
}

impl PostgresDataSourceAnalyticsRepository {
    pub fn new(pool: &PgPool) -> Self {
        Self { pool: pool.clone() }
    }

    fn map_row(row: &postgres::Row) -> Result<DataSourceAnalyticsSnapshot, DomainError> {
        let data_source_id = DataSourceId(row.get("data_source_id"));
        let last_import = match row.get::<_, Option<Uuid>>("last_import_id") {
            Some(id) => {
                let status: String = row.get("last_import_status");
                Some(DataImportRun {
                    id,
                    data_source_id,
                    job_id: None,
                    started_at: row.get("last_import_started_at"),
                    finished_at: row.get("last_import_finished_at"),
                    status: ImportRunStatus::from_str(&status)?,
                    failure_message: row.get("last_import_failure_message"),
                    facts: ImportRunFacts {
                        added_measurements: row.get("last_import_added_measurements"),
                        added_stations: row.get("last_import_added_stations"),
                        warning_count: row.get("last_import_warning_count"),
                        error_count: row.get("last_import_error_count"),
                    },
                })
            }
            None => None,
        };
        Ok(DataSourceAnalyticsSnapshot {
            data_source_id,
            station_count: row.get::<_, i64>("station_count") as usize,
            channel_count: row.get::<_, i64>("channel_count") as usize,
            first_data_at: row.get("first_data_at"),
            last_data_at: row.get("last_data_at"),
            has_full_current_year: row.get("has_full_current_year"),
            coverage_checked_until: row.get("coverage_checked_until"),
            last_import,
            last_import_warnings: row.get("last_import_warning_count"),
            last_import_errors: row.get("last_import_error_count"),
            computed_at: row.get("computed_at"),
            stale: row.get("stale"),
        })
    }

    /// The stored `last_import_*` columns of a snapshot: all `None` for a source
    /// that never imported, otherwise the run's facts.
    #[allow(clippy::type_complexity)]
    fn import_columns(
        snapshot: &DataSourceAnalyticsSnapshot,
    ) -> (
        Option<Uuid>,
        Option<&'static str>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<String>,
        i64,
        i64,
        i64,
        i64,
    ) {
        match &snapshot.last_import {
            Some(run) => (
                Some(run.id),
                Some(run.status.as_str()),
                Some(run.started_at),
                run.finished_at,
                run.failure_message.clone(),
                run.facts.added_measurements,
                run.facts.added_stations,
                snapshot.last_import_warnings,
                snapshot.last_import_errors,
            ),
            None => (None, None, None, None, None, 0, 0, 0, 0),
        }
    }
}

impl DataSourceAnalyticsSnapshotStore for PostgresDataSourceAnalyticsRepository {
    fn find(&self, id: DataSourceId) -> Result<Option<DataSourceAnalyticsSnapshot>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let row = client
            .query_opt(
                "SELECT data_source_id, station_count, channel_count, first_data_at, \
                 last_data_at, has_full_current_year, coverage_checked_until, \
                 last_import_id, last_import_status, last_import_started_at, \
                 last_import_finished_at, last_import_failure_message, \
                 last_import_added_measurements, last_import_added_stations, \
                 last_import_warning_count, last_import_error_count, computed_at, stale \
                 FROM data_source_analytics WHERE data_source_id = $1",
                &[&id.0],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        row.as_ref().map(Self::map_row).transpose()
    }

    fn upsert(&self, snapshot: &DataSourceAnalyticsSnapshot) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let (
            run_id,
            run_status,
            run_started_at,
            run_finished_at,
            run_failure_message,
            run_added_measurements,
            run_added_stations,
            run_warnings,
            run_errors,
        ) = Self::import_columns(snapshot);
        client
            .execute(
                "INSERT INTO data_source_analytics \
                 (data_source_id, station_count, channel_count, first_data_at, last_data_at, \
                  has_full_current_year, coverage_checked_until, last_import_id, \
                  last_import_status, last_import_started_at, last_import_finished_at, \
                  last_import_failure_message, last_import_added_measurements, \
                  last_import_added_stations, last_import_warning_count, \
                  last_import_error_count, computed_at, stale) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, \
                         $15, $16, $17, $18) \
                 ON CONFLICT (data_source_id) DO UPDATE SET \
                  -- `stale` is sticky against a *newer* invalidation: a computation
                  -- that finished before the last failed import must not clear the
                  -- marker just because it arrives afterwards. Only a computation at
                  -- least as new as the invalidation clears it.
                  station_count = EXCLUDED.station_count, \
                  channel_count = EXCLUDED.channel_count, \
                  first_data_at = EXCLUDED.first_data_at, \
                  last_data_at = EXCLUDED.last_data_at, \
                  has_full_current_year = EXCLUDED.has_full_current_year, \
                  coverage_checked_until = EXCLUDED.coverage_checked_until, \
                  last_import_id = EXCLUDED.last_import_id, \
                  last_import_status = EXCLUDED.last_import_status, \
                  last_import_started_at = EXCLUDED.last_import_started_at, \
                  last_import_finished_at = EXCLUDED.last_import_finished_at, \
                  last_import_failure_message = EXCLUDED.last_import_failure_message, \
                  last_import_added_measurements = EXCLUDED.last_import_added_measurements, \
                  last_import_added_stations = EXCLUDED.last_import_added_stations, \
                  last_import_warning_count = EXCLUDED.last_import_warning_count, \
                  last_import_error_count = EXCLUDED.last_import_error_count, \
                  computed_at = EXCLUDED.computed_at, \
                  stale = EXCLUDED.stale \
                      OR (data_source_analytics.invalidated_at IS NOT NULL \
                          AND data_source_analytics.invalidated_at >= EXCLUDED.computed_at) \
                 WHERE data_source_analytics.computed_at <= EXCLUDED.computed_at",
                &[
                    &snapshot.data_source_id.0,
                    &(snapshot.station_count as i64),
                    &(snapshot.channel_count as i64),
                    &snapshot.first_data_at,
                    &snapshot.last_data_at,
                    &snapshot.has_full_current_year,
                    &snapshot.coverage_checked_until,
                    &run_id,
                    &run_status,
                    &run_started_at,
                    &run_finished_at,
                    &run_failure_message,
                    &run_added_measurements,
                    &run_added_stations,
                    &run_warnings,
                    &run_errors,
                    &snapshot.computed_at,
                    &snapshot.stale,
                ],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(())
    }

    fn mark_stale(&self, id: DataSourceId) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        client
            .execute(
                "UPDATE data_source_analytics \
                 SET stale = TRUE, invalidated_at = now() \
                 WHERE data_source_id = $1",
                &[&id.0],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration, Utc};

    use testcontainers::runners::SyncRunner;
    use testcontainers_modules::postgres::Postgres;
    use uuid::Uuid;

    use super::PostgresDataSourceAnalyticsRepository;
    use crate::adapter::driven::postgres::PostgresDataSourceRepository;
    use crate::adapter::driven::postgres::create_pool;
    use crate::core::domain::configuration::configuration::value_objects::DatabaseConfiguration;
    use crate::core::domain::data_source::data_source::DataSource;
    use crate::core::domain::data_source::data_source::value_objects::Id;
    use crate::core::domain::data_source::import_run::{
        DataImportRun, ImportRunFacts, ImportRunStatus,
    };
    use crate::core::domain::data_source::repository_port::DataSourceRepository;
    use crate::core::domain::data_source_analytics::DataSourceAnalyticsSnapshot;
    use crate::core::domain::data_source_analytics::repository_port::DataSourceAnalyticsSnapshotStore;

    /// A running Postgres test instance plus the repositories under test. The
    /// container handle must stay alive: dropping it stops the database.
    struct TestDb {
        repository: PostgresDataSourceAnalyticsRepository,
        data_source_repository: PostgresDataSourceRepository,
        _container: testcontainers::Container<Postgres>,
    }

    impl TestDb {
        fn new() -> Self {
            let database_user = "bike_counter_test_user";
            let database_password = "bike_counter_test_password";
            let database_name = "bike_counter_test";
            let container = Postgres::default()
                .with_user(database_user)
                .with_password(database_password)
                .with_db_name(database_name)
                .start()
                .unwrap();
            let url = format!(
                "postgres://127.0.0.1:{}/{}",
                container.get_host_port_ipv4(5432).unwrap(),
                database_name
            );
            let configuration = DatabaseConfiguration::new(
                url,
                database_user.to_string(),
                database_password.to_string(),
                database_name.to_string(),
            )
            .unwrap();
            let pool = create_pool(&configuration).unwrap();
            Self {
                repository: PostgresDataSourceAnalyticsRepository::new(&pool),
                data_source_repository: PostgresDataSourceRepository::new(&pool),
                _container: container,
            }
        }

        fn create_data_source(&self, name: &str) -> Id {
            let data_source = DataSource::new(
                name.to_string(),
                "münster_opendata_github_provider".to_string(),
            );
            self.data_source_repository
                .upsert(data_source.clone())
                .unwrap();
            data_source.id
        }
    }

    fn snapshot(id: Id, computed_at: DateTime<Utc>) -> DataSourceAnalyticsSnapshot {
        let mut run =
            DataImportRun::start(Uuid::new_v4(), id, None, computed_at - Duration::minutes(5));
        run.status = ImportRunStatus::Finished;
        run.finished_at = Some(computed_at);
        run.facts = ImportRunFacts {
            added_measurements: 12,
            added_stations: 3,
            warning_count: 2,
            error_count: 1,
        };
        DataSourceAnalyticsSnapshot {
            data_source_id: id,
            station_count: 3,
            channel_count: 4,
            first_data_at: Some(computed_at - Duration::days(400)),
            last_data_at: Some(computed_at - Duration::hours(1)),
            has_full_current_year: true,
            coverage_checked_until: Some(computed_at + Duration::days(5)),
            last_import: Some(run),
            last_import_warnings: 2,
            last_import_errors: 1,
            computed_at,
            stale: false,
        }
    }

    #[test]
    fn a_source_has_no_snapshot_before_it_was_computed() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        assert!(db.repository.find(id).unwrap().is_none());
    }

    #[test]
    fn the_snapshot_round_trips_through_the_upsert() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        let computed_at = DateTime::parse_from_rfc3339("2026-09-03T08:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let stored = snapshot(id, computed_at);
        db.repository.upsert(&stored).unwrap();

        let read = db.repository.find(id).unwrap().expect("the row exists");
        assert_eq!(read.station_count, 3);
        assert_eq!(read.channel_count, 4);
        assert_eq!(read.first_data_at, stored.first_data_at);
        assert_eq!(read.last_data_at, stored.last_data_at);
        assert!(read.has_full_current_year);
        assert_eq!(read.coverage_checked_until, stored.coverage_checked_until);
        assert_eq!(read.computed_at, computed_at);
        assert!(!read.stale);
        let run = read.last_import.expect("the run is stored");
        assert_eq!(run.id, stored.last_import.as_ref().unwrap().id);
        assert_eq!(run.status, ImportRunStatus::Finished);
        assert_eq!(run.facts.added_measurements, 12);
        assert_eq!(read.last_import_warnings, 2);
        assert_eq!(read.last_import_errors, 1);

        // A newer computation replaces the row instead of adding one.
        let later = snapshot(id, computed_at + Duration::hours(1));
        db.repository.upsert(&later).unwrap();
        let replaced = db.repository.find(id).unwrap().unwrap();
        assert_eq!(replaced.computed_at, computed_at + Duration::hours(1));
    }

    #[test]
    fn a_failed_import_does_not_overwrite_the_last_good_row() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        let computed_at = DateTime::parse_from_rfc3339("2026-09-03T08:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        db.repository.upsert(&snapshot(id, computed_at)).unwrap();

        // The import failed: only the staleness marker is written.
        db.repository.mark_stale(id).unwrap();

        let read = db.repository.find(id).unwrap().expect("the row is kept");
        assert!(read.stale, "the row is not served as current");
        assert_eq!(read.station_count, 3, "the last good numbers survive");
        assert_eq!(read.computed_at, computed_at);
    }

    #[test]
    fn a_late_fallback_does_not_overwrite_a_newer_preload() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        let preload_at = DateTime::parse_from_rfc3339("2026-09-03T08:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        // The job preloads the finalized run: every station, the final numbers.
        db.repository.upsert(&snapshot(id, preload_at)).unwrap();

        // The on-demand fallback started earlier, while the run was RUNNING.
        // Its computation finishes afterwards and is written last: it must not
        // win over the newer preload (fewer stations, a RUNNING run).
        let mut fallback = snapshot(id, preload_at - Duration::minutes(10));
        fallback.station_count = 1;
        let run = fallback
            .last_import
            .as_mut()
            .expect("the fallback names a run");
        run.status = ImportRunStatus::Running;
        run.finished_at = None;
        db.repository.upsert(&fallback).unwrap();

        let read = db.repository.find(id).unwrap().expect("the row exists");
        assert_eq!(
            read.station_count, 3,
            "the newer computation wins regardless of the write order"
        );
        assert_eq!(read.computed_at, preload_at);
        assert_eq!(
            read.last_import.expect("the run is stored").status,
            ImportRunStatus::Finished,
            "the finalized run's numbers survive the stale fallback"
        );
    }

    #[test]
    fn a_preload_after_an_invalidation_clears_stale() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        let invalidated_before = Utc::now() - Duration::hours(2);
        db.repository
            .upsert(&snapshot(id, invalidated_before))
            .unwrap();
        db.repository.mark_stale(id).unwrap();
        assert!(
            db.repository.find(id).unwrap().unwrap().stale,
            "the failed import marks the row stale"
        );

        // A computation that finished *after* the invalidation is current again
        // and clears the marker.
        db.repository.upsert(&snapshot(id, Utc::now())).unwrap();
        let fresh = db.repository.find(id).unwrap().expect("the row exists");
        assert!(
            !fresh.stale,
            "a computation newer than the invalidation clears stale"
        );
        assert_eq!(fresh.station_count, 3);
    }

    #[test]
    fn an_older_fallback_does_not_clear_a_newer_invalidation() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        let existing_at = Utc::now() - Duration::hours(2);
        db.repository.upsert(&snapshot(id, existing_at)).unwrap();
        db.repository.mark_stale(id).unwrap();

        // The late fallback computed before the invalidation but *after* the
        // stored row, so it passes the freshness guard and updates the numbers
        // — yet the invalidation is newer than its computation, so the row must
        // stay stale and keep being recomputed.
        let mut fallback = snapshot(id, Utc::now() - Duration::minutes(30));
        fallback.station_count = 1;
        db.repository.upsert(&fallback).unwrap();

        let read = db.repository.find(id).unwrap().expect("the row exists");
        assert_eq!(
            read.station_count, 1,
            "the newer computation updated the row"
        );
        assert!(
            read.stale,
            "an older fallback must not clear a newer invalidation"
        );
    }

    #[test]
    fn marking_a_missing_row_stale_is_a_no_op() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        db.repository.mark_stale(id).unwrap();
        assert!(db.repository.find(id).unwrap().is_none());
    }

    #[test]
    fn deleting_a_data_source_cascades_to_its_snapshot() {
        let db = TestDb::new();
        let id = db.create_data_source("Münster");
        db.repository
            .upsert(&snapshot(
                id,
                DateTime::parse_from_rfc3339("2026-09-03T08:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ))
            .unwrap();

        db.data_source_repository.delete(id).unwrap();
        assert!(db.repository.find(id).unwrap().is_none());
    }
}
