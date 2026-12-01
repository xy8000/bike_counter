//! Postgres-backed [`DataImportRunRepository`] implementation.
//!
//! The `data_source_imports` table stores one row per per-source import run so
//! the data-sources UI can show per-source last-import facts. Rows are written
//! by the data-source update service and read back newest-first per source.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
use crate::core::domain::data_source::import_run::{
    DataImportRun, ImportRunFacts, ImportRunPage, ImportRunStatus,
};
use crate::core::domain::data_source::import_run_port::DataImportRunRepository;
use crate::core::domain::error::DomainError;

use super::pool::PgPool;

pub struct PostgresImportRunRepository {
    pool: PgPool,
}

impl PostgresImportRunRepository {
    pub fn new(pool: &PgPool) -> Self {
        Self { pool: pool.clone() }
    }

    fn map_row(row: &postgres::Row) -> Result<DataImportRun, DomainError> {
        let status: String = row.get("status");
        Ok(DataImportRun {
            id: row.get("id"),
            data_source_id: DataSourceId(row.get("data_source_id")),
            job_id: row.get("job_id"),
            started_at: row.get("started_at"),
            finished_at: row.get("finished_at"),
            status: ImportRunStatus::from_str(&status)?,
            failure_message: row.get("failure_message"),
            facts: ImportRunFacts {
                added_measurements: row.get("added_measurements"),
                added_stations: row.get("added_stations"),
                warning_count: row.get("warning_count"),
                error_count: row.get("error_count"),
            },
        })
    }
}

impl DataImportRunRepository for PostgresImportRunRepository {
    fn insert(&self, run: &DataImportRun) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        client
            .execute(
                "INSERT INTO data_source_imports \
                 (id, data_source_id, job_id, started_at, finished_at, status, failure_message, \
                  added_measurements, added_stations, warning_count, error_count) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
                &[
                    &run.id,
                    &run.data_source_id.0,
                    &run.job_id,
                    &run.started_at,
                    &run.finished_at,
                    &run.status.as_str(),
                    &run.failure_message,
                    &run.facts.added_measurements,
                    &run.facts.added_stations,
                    &run.facts.warning_count,
                    &run.facts.error_count,
                ],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(())
    }

    fn update_progress(&self, id: Uuid, facts: ImportRunFacts) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Only the RUNNING row may be updated: a late progress report must never
        // overwrite the final snapshot written by finish/fail.
        client
            .execute(
                "UPDATE data_source_imports SET added_measurements = $2, added_stations = $3, \
                 warning_count = $4, error_count = $5 \
                 WHERE id = $1 AND status = 'RUNNING'",
                &[
                    &id,
                    &facts.added_measurements,
                    &facts.added_stations,
                    &facts.warning_count,
                    &facts.error_count,
                ],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(())
    }

    fn finish(&self, id: Uuid, finished_at: DateTime<Utc>) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let updated = client
            .execute(
                "UPDATE data_source_imports SET status = 'FINISHED', finished_at = $2, \
                 failure_message = NULL WHERE id = $1 AND status = 'RUNNING'",
                &[&id, &finished_at],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        if updated == 0 {
            return Err(DomainError::InvalidQuery(format!(
                "import run {id} is not RUNNING and cannot be finished"
            )));
        }
        Ok(())
    }

    fn fail(&self, id: Uuid, finished_at: DateTime<Utc>, message: &str) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let updated = client
            .execute(
                "UPDATE data_source_imports SET status = 'FAILED', finished_at = $2, \
                 failure_message = $3 WHERE id = $1 AND status = 'RUNNING'",
                &[&id, &finished_at, &message],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        if updated == 0 {
            return Err(DomainError::InvalidQuery(format!(
                "import run {id} is not RUNNING and cannot be failed"
            )));
        }
        Ok(())
    }

    fn finish_with_facts(
        &self,
        id: Uuid,
        finished_at: DateTime<Utc>,
        facts: ImportRunFacts,
    ) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let updated = client
            .execute(
                "UPDATE data_source_imports SET status = 'FINISHED', finished_at = $2, \
                 failure_message = NULL, added_measurements = $3, added_stations = $4, \
                 warning_count = $5, error_count = $6 \
                 WHERE id = $1 AND status = 'RUNNING'",
                &[
                    &id,
                    &finished_at,
                    &facts.added_measurements,
                    &facts.added_stations,
                    &facts.warning_count,
                    &facts.error_count,
                ],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        if updated == 0 {
            return Err(DomainError::InvalidQuery(format!(
                "import run {id} is not RUNNING and cannot be finished"
            )));
        }
        Ok(())
    }

    fn fail_with_facts(
        &self,
        id: Uuid,
        finished_at: DateTime<Utc>,
        message: &str,
        facts: ImportRunFacts,
    ) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let updated = client
            .execute(
                "UPDATE data_source_imports SET status = 'FAILED', finished_at = $2, \
                 failure_message = $3, added_measurements = $4, added_stations = $5, \
                 warning_count = $6, error_count = $7 \
                 WHERE id = $1 AND status = 'RUNNING'",
                &[
                    &id,
                    &finished_at,
                    &message,
                    &facts.added_measurements,
                    &facts.added_stations,
                    &facts.warning_count,
                    &facts.error_count,
                ],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        if updated == 0 {
            return Err(DomainError::InvalidQuery(format!(
                "import run {id} is not RUNNING and cannot be failed"
            )));
        }
        Ok(())
    }

    fn latest_by_data_source(
        &self,
        data_source_id: DataSourceId,
    ) -> Result<Option<DataImportRun>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let row = client
            .query_opt(
                "SELECT id, data_source_id, job_id, started_at, finished_at, status, failure_message, \
                        added_measurements, added_stations, warning_count, error_count \
                 FROM data_source_imports \
                 WHERE data_source_id = $1 \
                 ORDER BY started_at DESC LIMIT 1",
                &[&data_source_id.0],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        row.map(|row| Self::map_row(&row)).transpose()
    }

    fn list_by_data_source(
        &self,
        data_source_id: DataSourceId,
    ) -> Result<Vec<DataImportRun>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let rows = client
            .query(
                "SELECT id, data_source_id, job_id, started_at, finished_at, status, failure_message, \
                        added_measurements, added_stations, warning_count, error_count \
                 FROM data_source_imports \
                 WHERE data_source_id = $1 \
                 ORDER BY started_at DESC, id DESC",
                &[&data_source_id.0],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        rows.iter().map(Self::map_row).collect()
    }

    fn list_page_by_data_source(
        &self,
        data_source_id: DataSourceId,
        offset: usize,
        limit: usize,
    ) -> Result<ImportRunPage, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let offset = i64::try_from(offset).map_err(|_| {
            DomainError::InvalidQuery("offset is too large for the database".to_string())
        })?;
        let limit = i64::try_from(limit).map_err(|_| {
            DomainError::InvalidQuery("limit is too large for the database".to_string())
        })?;

        let aggregates = client
            .query_one(
                "SELECT COUNT(*) AS total, \
                        AVG(CASE WHEN status = 'FINISHED' AND finished_at IS NOT NULL \
                                 THEN EXTRACT(EPOCH FROM (finished_at - started_at)) END)::bigint \
                            AS average_duration \
                 FROM data_source_imports \
                 WHERE data_source_id = $1",
                &[&data_source_id.0],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let total: i64 = aggregates.get("total");
        let average_duration_seconds: Option<i64> = aggregates.get("average_duration");

        let rows = client
            .query(
                "SELECT id, data_source_id, job_id, started_at, finished_at, status, failure_message, \
                        added_measurements, added_stations, warning_count, error_count \
                 FROM data_source_imports \
                 WHERE data_source_id = $1 \
                 ORDER BY started_at DESC, id DESC \
                 LIMIT $2 OFFSET $3",
                &[&data_source_id.0, &limit, &offset],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let items = rows
            .iter()
            .map(Self::map_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ImportRunPage {
            items,
            total: total.max(0) as u64,
            average_duration_seconds,
        })
    }

    fn finalize_orphaned_running(&self, older_than: DateTime<Utc>) -> Result<u64, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Job-linked orphans: a RUNNING run whose aggregate job already reached a
        // terminal state was abandoned by a worker that is gone or stuck (a
        // healthy worker finalizes its own run before the job goes terminal).
        // The run's status mirrors the job faithfully: a FINISHED job means the
        // import (and therefore its duration) may count as successful, while a
        // FAILED/CANCELLED job means the run failed and must stay out of the
        // successful-only average duration. The job status is named in the
        // message so the reason is visible, and an existing `failure_message` is
        // never overwritten. Finished-at mirrors the job's own finish time so the
        // UI duration is accurate.
        let job_linked = client
            .execute(
                "UPDATE data_source_imports AS dsi \
                 SET status = CASE WHEN j.status = 'FINISHED' THEN 'FINISHED' ELSE 'FAILED' END, \
                     finished_at = COALESCE(j.finished_at, now()), \
                     failure_message = COALESCE( \
                         dsi.failure_message, \
                         CASE WHEN j.status = 'FINISHED' THEN NULL \
                              ELSE 'abandoned: aggregate job ' || j.status END) \
                 FROM jobs j \
                 WHERE dsi.status = 'RUNNING' \
                   AND j.id = dsi.job_id \
                   AND j.status IN ('FINISHED', 'FAILED', 'CANCELLED')",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Unlinked-orphan safety net: a RUNNING run without a job reference that
        // started before `older_than` can never be finalized by a live worker.
        // There is no job status to mirror here, and no evidence the import
        // failed (it may well have completed before its bookkeeping), so it
        // keeps the historical FINISHED outcome.
        let unlinked = client
            .execute(
                "UPDATE data_source_imports \
                 SET status = 'FINISHED', finished_at = now(), failure_message = NULL \
                 WHERE status = 'RUNNING' AND job_id IS NULL AND started_at < $1",
                &[&older_than],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(job_linked + unlinked)
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use chrono::{DateTime, Duration, Utc};
    use postgres::{Config as PostgresConfig, NoTls};
    use testcontainers::runners::SyncRunner;
    use testcontainers_modules::postgres::Postgres;
    use uuid::Uuid;

    use super::PostgresImportRunRepository;
    use crate::adapter::driven::postgres::{PostgresDataSourceRepository, create_pool};
    use crate::core::domain::configuration::configuration::value_objects::DatabaseConfiguration;
    use crate::core::domain::data_source::data_source::DataSource;
    use crate::core::domain::data_source::data_source::value_objects::Id;
    use crate::core::domain::data_source::import_run::{DataImportRun, ImportRunFacts};
    use crate::core::domain::data_source::import_run_port::DataImportRunRepository;
    use crate::core::domain::data_source::repository_port::DataSourceRepository;

    /// A running Postgres test instance plus the repositories under test.
    struct TestDb {
        repository: PostgresImportRunRepository,
        data_source_repository: PostgresDataSourceRepository,
        url: String,
        user: String,
        password: String,
        dbname: String,
        // Keep the container handle alive for the lifetime of the test:
        // dropping it would stop the container and close the connection.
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
                url.clone(),
                database_user.to_string(),
                database_password.to_string(),
                database_name.to_string(),
            )
            .unwrap();
            let pool = create_pool(&configuration).unwrap();
            Self {
                repository: PostgresImportRunRepository::new(&pool),
                data_source_repository: PostgresDataSourceRepository::new(&pool),
                url,
                user: database_user.to_string(),
                password: database_password.to_string(),
                dbname: database_name.to_string(),
                _container: container,
            }
        }

        /// A raw synchronous connection for inserting `jobs` rows and asserting
        /// exact per-row state (the import-run repository has no find-by-id).
        fn raw_client(&self) -> postgres::Client {
            let mut config = PostgresConfig::from_str(&self.url).unwrap();
            config
                .user(&self.user)
                .password(&self.password)
                .dbname(&self.dbname);
            config.connect(NoTls).unwrap()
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

    #[test]
    fn insert_finish_and_read_latest_round_trip() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Münster");
        let now = DateTime::parse_from_rfc3339("2024-01-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let run = DataImportRun::start(Uuid::new_v4(), data_source_id, None, now);
        db.repository.insert(&run).unwrap();

        db.repository
            .finish(run.id, now + Duration::seconds(90))
            .unwrap();

        let latest = db
            .repository
            .latest_by_data_source(data_source_id)
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, run.id);
        assert_eq!(latest.status.as_str(), "FINISHED");
        assert!(latest.finished_at.is_some());
    }

    #[test]
    fn fail_sets_failure_message_and_latest_wins_by_started_at() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Bonn");
        let earlier = DateTime::parse_from_rfc3339("2024-01-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let later = DateTime::parse_from_rfc3339("2024-01-01T11:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let first = DataImportRun::start(Uuid::new_v4(), data_source_id, None, earlier);
        db.repository.insert(&first).unwrap();
        db.repository
            .finish(first.id, earlier + Duration::seconds(30))
            .unwrap();

        let second = DataImportRun::start(Uuid::new_v4(), data_source_id, None, later);
        db.repository.insert(&second).unwrap();
        db.repository
            .fail(
                second.id,
                later + Duration::seconds(10),
                "provider unreachable",
            )
            .unwrap();

        let latest = db
            .repository
            .latest_by_data_source(data_source_id)
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, second.id);
        assert_eq!(latest.status.as_str(), "FAILED");
        assert_eq!(
            latest.failure_message.as_deref(),
            Some("provider unreachable")
        );
    }

    #[test]
    fn finishing_a_non_running_run_is_an_error() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Hamburg");
        let now = Utc::now();
        let run = DataImportRun::start(Uuid::new_v4(), data_source_id, None, now);
        db.repository.insert(&run).unwrap();
        db.repository
            .finish(run.id, now + Duration::seconds(1))
            .unwrap();
        assert!(
            db.repository
                .finish(run.id, now + Duration::seconds(2))
                .is_err()
        );
    }

    #[test]
    fn finish_with_facts_records_the_import_outcome() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Münster");
        let now = DateTime::parse_from_rfc3339("2024-01-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let run = DataImportRun::start(Uuid::new_v4(), data_source_id, None, now);
        db.repository.insert(&run).unwrap();
        let facts = ImportRunFacts {
            added_measurements: 42,
            added_stations: 3,
            warning_count: 2,
            error_count: 1,
        };
        db.repository
            .finish_with_facts(run.id, now + Duration::seconds(60), facts)
            .unwrap();

        let latest = db
            .repository
            .latest_by_data_source(data_source_id)
            .unwrap()
            .unwrap();
        assert_eq!(latest.status.as_str(), "FINISHED");
        assert_eq!(latest.facts, facts);
    }

    #[test]
    fn update_progress_updates_running_runs_and_ignores_late_reports() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Leipzig");
        let now = DateTime::parse_from_rfc3339("2024-01-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let run = DataImportRun::start(Uuid::new_v4(), data_source_id, None, now);
        db.repository.insert(&run).unwrap();

        let progress = ImportRunFacts {
            added_measurements: 120,
            added_stations: 2,
            warning_count: 3,
            error_count: 1,
        };
        db.repository.update_progress(run.id, progress).unwrap();

        let latest = db
            .repository
            .latest_by_data_source(data_source_id)
            .unwrap()
            .unwrap();
        assert_eq!(latest.status.as_str(), "RUNNING");
        assert_eq!(latest.facts, progress);

        // A late progress report after the final snapshot must not overwrite it.
        let final_facts = ImportRunFacts {
            added_measurements: 500,
            added_stations: 4,
            warning_count: 5,
            error_count: 2,
        };
        db.repository
            .finish_with_facts(run.id, now + Duration::seconds(60), final_facts)
            .unwrap();
        db.repository.update_progress(run.id, progress).unwrap();

        let latest = db
            .repository
            .latest_by_data_source(data_source_id)
            .unwrap()
            .unwrap();
        assert_eq!(latest.status.as_str(), "FINISHED");
        assert_eq!(latest.facts, final_facts);
    }

    #[test]
    fn fail_with_facts_records_the_import_outcome() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Bonn");
        let now = DateTime::parse_from_rfc3339("2024-01-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let run = DataImportRun::start(Uuid::new_v4(), data_source_id, None, now);
        db.repository.insert(&run).unwrap();
        let facts = ImportRunFacts {
            added_measurements: 0,
            added_stations: 0,
            warning_count: 0,
            error_count: 4,
        };
        db.repository
            .fail_with_facts(
                run.id,
                now + Duration::seconds(10),
                "provider unreachable",
                facts,
            )
            .unwrap();

        let latest = db
            .repository
            .latest_by_data_source(data_source_id)
            .unwrap()
            .unwrap();
        assert_eq!(latest.status.as_str(), "FAILED");
        assert_eq!(
            latest.failure_message.as_deref(),
            Some("provider unreachable")
        );
        assert_eq!(latest.facts, facts);
    }

    #[test]
    fn list_by_data_source_returns_newest_first_with_facts() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Hamburg");
        let earlier = DateTime::parse_from_rfc3339("2024-01-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let later = DateTime::parse_from_rfc3339("2024-01-01T11:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let first = DataImportRun::start(Uuid::new_v4(), data_source_id, None, earlier);
        db.repository.insert(&first).unwrap();
        let first_facts = ImportRunFacts {
            added_measurements: 1,
            added_stations: 1,
            warning_count: 0,
            error_count: 0,
        };
        db.repository
            .finish_with_facts(first.id, earlier + Duration::seconds(30), first_facts)
            .unwrap();

        let second = DataImportRun::start(Uuid::new_v4(), data_source_id, None, later);
        db.repository.insert(&second).unwrap();
        db.repository
            .finish(second.id, later + Duration::seconds(30))
            .unwrap();

        let runs = db.repository.list_by_data_source(data_source_id).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].id, second.id, "newest run first");
        assert_eq!(runs[1].id, first.id);
        assert_eq!(runs[1].facts, first_facts);
    }

    #[test]
    fn list_page_by_data_source_returns_window_total_and_average() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Münster");
        let base = DateTime::parse_from_rfc3339("2024-01-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        // Three finished runs of 10s, 20s and 30s at increasing start times.
        let mut finished_ids = Vec::new();
        for (step, duration_seconds) in [(1, 10), (2, 20), (3, 30)] {
            let started_at = base + Duration::minutes(step);
            let run = DataImportRun::start(Uuid::new_v4(), data_source_id, None, started_at);
            db.repository.insert(&run).unwrap();
            db.repository
                .finish(run.id, started_at + Duration::seconds(duration_seconds))
                .unwrap();
            finished_ids.push(run.id);
        }

        // A newer failed run must appear first but stay out of the average.
        let failed_started_at = base + Duration::minutes(4);
        let failed = DataImportRun::start(Uuid::new_v4(), data_source_id, None, failed_started_at);
        db.repository.insert(&failed).unwrap();
        db.repository
            .fail(
                failed.id,
                failed_started_at + Duration::seconds(5),
                "provider unreachable",
            )
            .unwrap();

        // A cancelled import ends FAILED with the message "cancelled" (the
        // update service's Cancelled arm) and must not shape the average, even
        // though it is one of the shortest runs.
        let cancelled_started_at = base + Duration::minutes(5);
        let cancelled =
            DataImportRun::start(Uuid::new_v4(), data_source_id, None, cancelled_started_at);
        db.repository.insert(&cancelled).unwrap();
        db.repository
            .fail(
                cancelled.id,
                cancelled_started_at + Duration::seconds(1),
                "cancelled",
            )
            .unwrap();

        // An orphaned RUNNING run whose aggregate job FAILED is finalized by the
        // reaper as FAILED (not FINISHED), so it stays out of the average too.
        let mut client = db.raw_client();
        let failed_job = insert_job(&mut client, "FAILED");
        drop(client);
        let orphan_started_at = base + Duration::minutes(6);
        let orphan = DataImportRun::start(
            Uuid::new_v4(),
            data_source_id,
            Some(failed_job),
            orphan_started_at,
        );
        db.repository.insert(&orphan).unwrap();
        db.repository
            .finalize_orphaned_running(base + Duration::days(1))
            .unwrap();

        let first_page = db
            .repository
            .list_page_by_data_source(data_source_id, 0, 2)
            .unwrap();
        assert_eq!(first_page.total, 6);
        assert_eq!(first_page.items.len(), 2);
        assert_eq!(first_page.items[0].id, orphan.id, "newest run first");
        assert_eq!(
            first_page.items[0].status.as_str(),
            "FAILED",
            "an orphan of a failed job is not a successful run"
        );
        assert_eq!(
            first_page.items[0].failure_message.as_deref(),
            Some("abandoned: aggregate job FAILED")
        );
        assert_eq!(first_page.items[1].id, cancelled.id);
        assert_eq!(
            first_page.average_duration_seconds,
            Some(20),
            "average covers the finished 10s/20s/30s runs only"
        );

        let second_page = db
            .repository
            .list_page_by_data_source(data_source_id, 2, 2)
            .unwrap();
        assert_eq!(second_page.total, 6);
        assert_eq!(second_page.items.len(), 2);
        assert_eq!(second_page.items[0].id, failed.id);
        assert_eq!(second_page.items[1].id, finished_ids[2]);

        let beyond_end = db
            .repository
            .list_page_by_data_source(data_source_id, 10, 2)
            .unwrap();
        assert_eq!(beyond_end.total, 6);
        assert!(beyond_end.items.is_empty());
        assert_eq!(beyond_end.average_duration_seconds, Some(20));
    }

    #[test]
    fn finishing_with_facts_a_non_running_run_is_an_error() {
        let db = TestDb::new();
        let data_source_id = db.create_data_source("Düsseldorf");
        let now = Utc::now();
        let run = DataImportRun::start(Uuid::new_v4(), data_source_id, None, now);
        db.repository.insert(&run).unwrap();
        db.repository
            .finish(run.id, now + Duration::seconds(1))
            .unwrap();
        assert!(
            db.repository
                .finish_with_facts(
                    run.id,
                    now + Duration::seconds(2),
                    ImportRunFacts::default()
                )
                .is_err()
        );
    }

    /// Inserts a minimal `jobs` row (a `data_source_update` job) and returns its id.
    fn insert_job(client: &mut postgres::Client, status: &str) -> Uuid {
        let id = Uuid::new_v4();
        client
            .execute(
                "INSERT INTO jobs \
                 (id, name, job_type, status, started_at, finished_at, failure_message, metadata) \
                 VALUES ($1, 'data source update', 'data_source_update', $2, now(), now(), NULL, \
                         '{}'::jsonb)",
                &[&id, &status],
            )
            .unwrap();
        id
    }

    #[test]
    fn finalize_orphaned_running_reaps_terminal_and_unlinked_orphans() {
        let db = TestDb::new();
        let source_a = db.create_data_source("Bonn");
        let source_b = db.create_data_source("Münster");
        let source_c = db.create_data_source("Hamburg");

        let old = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let recent = DateTime::parse_from_rfc3339("2024-06-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        // The unlinked-orphan grace boundary (everything before it is stale).
        let older_than = DateTime::parse_from_rfc3339("2024-03-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let mut client = db.raw_client();
        let finished_job = insert_job(&mut client, "FINISHED");
        let running_job = insert_job(&mut client, "RUNNING");
        drop(client);

        // Orphan 1: RUNNING but its aggregate job is FINISHED -> reaped.
        let linked_orphan = DataImportRun::start(Uuid::new_v4(), source_a, Some(finished_job), old);
        db.repository.insert(&linked_orphan).unwrap();
        // Spared: RUNNING under a still-RUNNING job.
        let linked_live = DataImportRun::start(Uuid::new_v4(), source_b, Some(running_job), old);
        db.repository.insert(&linked_live).unwrap();
        // Orphan 2: unlinked and older than the grace window -> reaped.
        let unlinked_orphan = DataImportRun::start(Uuid::new_v4(), source_c, None, old);
        db.repository.insert(&unlinked_orphan).unwrap();
        // Spared: unlinked but started within the grace window.
        let unlinked_recent = DataImportRun::start(Uuid::new_v4(), source_c, None, recent);
        db.repository.insert(&unlinked_recent).unwrap();

        let reaped = db.repository.finalize_orphaned_running(older_than).unwrap();
        assert_eq!(reaped, 2, "job-terminal + stale unlinked runs are reaped");

        let mut client = db.raw_client();
        for (id, expected) in [
            (linked_orphan.id, "FINISHED"),
            (unlinked_orphan.id, "FINISHED"),
            (linked_live.id, "RUNNING"),
            (unlinked_recent.id, "RUNNING"),
        ] {
            let status: String = client
                .query_one(
                    "SELECT status FROM data_source_imports WHERE id = $1",
                    &[&id],
                )
                .unwrap()
                .get(0);
            assert_eq!(status, expected, "run {id} must stay {expected}");
        }
    }

    /// Inserts a minimal `data_source_update` job that already finished at
    /// `finished_at` with an explicit terminal status, and returns its id.
    fn insert_finished_job(
        client: &mut postgres::Client,
        status: &str,
        finished_at: DateTime<Utc>,
    ) -> Uuid {
        let id = Uuid::new_v4();
        client
            .execute(
                "INSERT INTO jobs \
                 (id, name, job_type, status, started_at, finished_at, failure_message, metadata) \
                 VALUES ($1, 'data source update', 'data_source_update', $2, $3, $3, NULL, \
                         '{}'::jsonb)",
                &[&id, &status, &finished_at],
            )
            .unwrap();
        id
    }

    #[test]
    fn finalize_orphaned_running_maps_the_terminal_job_status_faithfully() {
        let db = TestDb::new();
        let source_finished = db.create_data_source("Bonn");
        let source_failed = db.create_data_source("Münster");
        let source_cancelled = db.create_data_source("Hamburg");
        let source_existing = db.create_data_source("Leipzig");

        let started_at = DateTime::parse_from_rfc3339("2024-01-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let job_finished_at = started_at + Duration::seconds(30);

        let mut client = db.raw_client();
        let finished_job = insert_finished_job(&mut client, "FINISHED", job_finished_at);
        let failed_job = insert_finished_job(&mut client, "FAILED", job_finished_at);
        let cancelled_job = insert_finished_job(&mut client, "CANCELLED", job_finished_at);
        drop(client);

        let finished_run = DataImportRun::start(
            Uuid::new_v4(),
            source_finished,
            Some(finished_job),
            started_at,
        );
        db.repository.insert(&finished_run).unwrap();
        let failed_run =
            DataImportRun::start(Uuid::new_v4(), source_failed, Some(failed_job), started_at);
        db.repository.insert(&failed_run).unwrap();
        let cancelled_run = DataImportRun::start(
            Uuid::new_v4(),
            source_cancelled,
            Some(cancelled_job),
            started_at,
        );
        db.repository.insert(&cancelled_run).unwrap();
        // A run that already carries a failure message: the reaper must keep it
        // instead of replacing it with the generic "abandoned" text.
        let mut existing_message_run = DataImportRun::start(
            Uuid::new_v4(),
            source_existing,
            Some(failed_job),
            started_at,
        );
        existing_message_run.failure_message = Some("earlier provider warning".to_string());
        db.repository.insert(&existing_message_run).unwrap();

        let reaped = db
            .repository
            .finalize_orphaned_running(started_at + Duration::hours(1))
            .unwrap();
        assert_eq!(
            reaped, 4,
            "every RUNNING run under a terminal job is reaped"
        );

        let mut client = db.raw_client();
        for (id, expected_status, expected_message) in [
            (finished_run.id, "FINISHED", None),
            (
                failed_run.id,
                "FAILED",
                Some("abandoned: aggregate job FAILED"),
            ),
            (
                cancelled_run.id,
                "FAILED",
                Some("abandoned: aggregate job CANCELLED"),
            ),
            (
                existing_message_run.id,
                "FAILED",
                Some("earlier provider warning"),
            ),
        ] {
            let row = client
                .query_one(
                    "SELECT status, failure_message, finished_at \
                     FROM data_source_imports WHERE id = $1",
                    &[&id],
                )
                .unwrap();
            let status: String = row.get(0);
            let message: Option<String> = row.get(1);
            let finished_at: Option<DateTime<Utc>> = row.get(2);
            assert_eq!(
                status, expected_status,
                "run {id} must end {expected_status}"
            );
            assert_eq!(message.as_deref(), expected_message, "run {id} message");
            assert_eq!(
                finished_at,
                Some(job_finished_at),
                "run {id} mirrors the job's finish time"
            );
        }
    }
}
