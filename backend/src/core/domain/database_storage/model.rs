//! Read model of the on-disk storage footprint of this database.
//!
//! Every value is what PostgreSQL itself reports from its catalogs
//! (`pg_database_size`, `pg_total_relation_size`, `pg_stat_user_tables`), as raw
//! bytes, so an operator can cross-check a value against the same function in
//! `psql` (`pg_size_pretty`, used by `\l+` / `\dt+`, promotes units differently).

use chrono::{DateTime, Utc};

/// The storage footprint of the whole database plus its user tables.
///
/// `database_bytes` is the total on-disk footprint of **this** database (heap,
/// indexes, TOAST and the system catalogs). It excludes WAL, other databases in
/// the cluster and files outside Postgres (map tiles, object storage).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseFootprint {
    /// `pg_database_size(current_database())`.
    pub database_bytes: u64,
    /// Every user table in the `public` schema, biggest first.
    pub tables: Vec<TableFootprint>,
}

impl DatabaseFootprint {
    /// The summed size of every user table (heap + indexes + TOAST/FSM/VM).
    ///
    /// The difference to `database_bytes` is the system catalogs, free-space
    /// bookkeeping and anything else Postgres keeps in the database directory.
    pub fn table_bytes(&self) -> u64 {
        self.tables.iter().map(|table| table.total_bytes).sum()
    }
}

/// One user table, as reported by the Postgres catalogs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableFootprint {
    /// Relation name (`measurements`, `measurement_hourly`, …).
    pub name: String,
    /// `pg_total_relation_size`: heap + indexes + TOAST/FSM/VM.
    pub total_bytes: u64,
    /// `pg_relation_size`: the main heap fork only (TOAST excluded).
    pub heap_bytes: u64,
    /// `pg_indexes_size`: every index of the relation.
    pub index_bytes: u64,
    /// `pg_stat_user_tables.n_live_tup`, or `pg_class.reltuples` while the
    /// collector has not seen the relation yet: an **estimate**, never a `count(*)`.
    pub row_estimate: i64,
    /// `pg_stat_user_tables.n_dead_tup`: rows still occupying space until
    /// vacuum rewrites the relation.
    pub dead_tuples: i64,
    /// `pg_stat_user_tables.last_autovacuum`, absent when the relation has never
    /// been autovacuumed (or the stats collector has no entry yet).
    pub last_autovacuum: Option<DateTime<Utc>>,
}
