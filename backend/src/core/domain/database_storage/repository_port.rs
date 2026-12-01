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
    /// Returns [`DomainError::Unavailable`] when the connected role lost
    /// `CONNECT` (or cannot read the catalog / `pg_read_all_stats`): that is a
    /// deployment restriction the UI renders as "unavailable", not an internal
    /// failure. This is not about `SELECT` on a table — the relation-size
    /// functions do not check table ACLs, and a role without `SELECT` still gets
    /// a footprint with `NULL` statistics counters (`dead_tuples = 0`,
    /// `last_autovacuum = NULL`; the `reltuples` fallback keeps the row estimate
    /// sane).
    fn footprint(&self) -> Result<DatabaseFootprint, DomainError>;
}
