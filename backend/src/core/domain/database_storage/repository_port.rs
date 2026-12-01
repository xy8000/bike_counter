//! Driven (outbound) port for reading the database storage footprint.
//!
//! Implemented by `PostgresDatabaseStorageRepository`, which is the only place
//! that knows the catalog functions (`pg_database_size`, `pg_total_relation_size`,
//! `pg_stat_user_tables`). The application layer only sees bytes and counters.

use crate::core::domain::database_storage::model::DatabaseFootprint;
use crate::core::domain::error::DomainError;

pub trait StorageFootprintReader: Send + Sync {
    /// The current footprint of this database and its user tables.
    ///
    /// Returns [`DomainError::Unavailable`] when the connected role may not read
    /// the catalogs (e.g. no `CONNECT` on the database, no `SELECT` on a
    /// relation): that is a deployment restriction the UI renders as
    /// "unavailable", not an internal failure.
    fn footprint(&self) -> Result<DatabaseFootprint, DomainError>;
}
