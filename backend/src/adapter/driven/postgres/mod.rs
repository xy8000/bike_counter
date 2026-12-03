//! Postgres-driven adapters: the shared connection pool, one repository per
//! persistence port, and the health check.
//!
//! The synchronous `postgres` client must only be used from a blocking context
//! (`spawn_blocking`); see [`pool`] for details. Every repository and the
//! health check borrow connections from the one shared [`PgPool`], so
//! independent operations run concurrently instead of being serialized behind
//! a per-repository `Mutex<Client>`.

pub mod asset_repository;
pub mod channel_repository;
pub mod counting_station_repository;
pub mod data_source_analytics_repository;
pub mod data_source_repository;
pub mod database_storage_repository;
pub mod health_check;
pub mod import_run_repository;
pub mod job_repository;
pub mod measurement_repository;
pub mod opendata_file_repository;
pub mod opendata_measurement_reader;
pub mod persistent_state_repository;
pub mod pool;
pub mod provider_message_repository;

pub use asset_repository::PostgresAssetRepository;
pub use channel_repository::PostgresChannelRepository;
pub use counting_station_repository::PostgresCountingStationRepository;
pub use data_source_analytics_repository::PostgresDataSourceAnalyticsRepository;
pub use data_source_repository::PostgresDataSourceRepository;
pub use database_storage_repository::PostgresDatabaseStorageRepository;
pub use health_check::PostgresHealthCheck;
pub use import_run_repository::PostgresImportRunRepository;
pub use job_repository::PostgresJobRepository;
pub use measurement_repository::PostgresMeasurementRepository;
pub use opendata_file_repository::PostgresOpenDataFileRepository;
pub use opendata_measurement_reader::PostgresOpenDataMeasurementReader;
pub use persistent_state_repository::PostgresPersistentStateRepository;
pub use pool::{RefineryMigrationRunner, create_pool_only};
// `create_pool` is the default-preserving wrapper: production wiring always
// passes the configured pool settings, only the repository tests use the default.
#[cfg(test)]
pub use pool::create_pool;
pub(crate) use pool::db_error;
pub use provider_message_repository::PostgresProviderMessageRepository;
