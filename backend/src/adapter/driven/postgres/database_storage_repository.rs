//! Postgres adapter for the database storage footprint.
//!
//! This is the only place in the backend that reads the catalog functions
//! (`pg_database_size`, `pg_total_relation_size`, `pg_relation_size`,
//! `pg_indexes_size`) and `pg_stat_user_tables`. Both queries are catalog reads
//! bounded by the number of relations, so their cost does not grow with the row
//! count of `measurements`.
//!
//! SQLSTATE `42501` (insufficient privilege) is mapped to
//! [`DomainError::Unavailable`] so the API can render "unavailable" instead of a
//! generic internal error. That covers the real failure `pg_database_size` can
//! raise — the role lost `CONNECT` (or cannot read the catalog /
//! `pg_read_all_stats`) after connecting — and is **not** about `SELECT` on a
//! table: the relation-size functions do not check table ACLs. A role that
//! merely lacks `SELECT` still gets a footprint; `pg_stat_user_tables` then
//! returns `NULL` counters, surfaced here as `dead_tuples = 0` and
//! `last_autovacuum = NULL`, while the `reltuples` fallback still yields a sane
//! row estimate.

use postgres::Row;
use postgres::error::SqlState;

use crate::core::domain::database_storage::model::{DatabaseFootprint, TableFootprint};
use crate::core::domain::database_storage::repository_port::StorageFootprintReader;
use crate::core::domain::error::DomainError;

use super::pool::PgPool;

/// Total on-disk size of the connected database (heap, indexes, TOAST and the
/// system catalogs — not WAL, not other databases).
const DATABASE_SIZE_SQL: &str = "SELECT pg_database_size(current_database())::bigint";

/// Every user table in `public`, biggest first. `pg_stat_user_tables` is joined
/// from the left so a relation without a statistics entry is still reported (its
/// counters read as 0 / `NULL`).
///
/// The row count prefers the statistics collector's live estimate and falls back
/// to the planner's `reltuples` while the collector has no entry for the relation
/// — which is the normal state right after a restore or a `CREATE TABLE ... AS`,
/// where `n_live_tup` reads 0 until the next flush, and would otherwise show a
/// multi-gigabyte table as having no rows.
const TABLE_SIZES_SQL: &str = "\
SELECT c.relname,
       pg_total_relation_size(c.oid)::bigint,
       pg_relation_size(c.oid)::bigint,
       pg_indexes_size(c.oid)::bigint,
       GREATEST(COALESCE(NULLIF(s.n_live_tup, 0), c.reltuples), 0)::bigint,
       COALESCE(s.n_dead_tup, 0)::bigint,
       s.last_autovacuum
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_stat_user_tables s ON s.relid = c.oid
WHERE n.nspname = 'public' AND c.relkind = 'r'
ORDER BY pg_total_relation_size(c.oid) DESC, c.relname";

/// Reads the storage footprint from the Postgres catalogs.
pub struct PostgresDatabaseStorageRepository {
    pool: PgPool,
}

impl PostgresDatabaseStorageRepository {
    pub fn new(pool: &PgPool) -> Self {
        Self { pool: pool.clone() }
    }
}

impl StorageFootprintReader for PostgresDatabaseStorageRepository {
    fn footprint(&self) -> Result<DatabaseFootprint, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;

        let database_row = client
            .query_one(DATABASE_SIZE_SQL, &[])
            .map_err(map_catalog_error)?;
        let rows = client
            .query(TABLE_SIZES_SQL, &[])
            .map_err(map_catalog_error)?;

        Ok(DatabaseFootprint {
            database_bytes: bytes_of(database_row.get(0)),
            tables: rows.iter().map(table_footprint).collect(),
        })
    }
}

/// Maps an SQLSTATE `42501` (insufficient privilege) to [`DomainError::Unavailable`];
/// every other failure stays a database error.
fn map_catalog_error(error: postgres::Error) -> DomainError {
    if is_permission_denied(error.code()) {
        // The message is logged, never echoed to the client (the handler maps
        // `Unavailable` to a fixed sentence).
        DomainError::Unavailable(format!(
            "the database role may not read the storage catalogs: {error}"
        ))
    } else {
        DomainError::Database(super::db_error(&error))
    }
}

fn is_permission_denied(code: Option<&SqlState>) -> bool {
    code == Some(&SqlState::INSUFFICIENT_PRIVILEGE)
}

/// Catalog sizes are `bigint`; `pg_total_relation_size`, `pg_relation_size` and
/// `pg_indexes_size` yield `NULL` when the relation vanished between the catalog
/// scan and the open, so `None` maps to `0`. A negative value is impossible in
/// practice but clamped so the byte counters stay unsigned.
fn bytes_of(value: Option<i64>) -> u64 {
    value
        .and_then(|bytes| u64::try_from(bytes).ok())
        .unwrap_or(0)
}

fn table_footprint(row: &Row) -> TableFootprint {
    TableFootprint {
        name: row.get(0),
        total_bytes: bytes_of(row.get(1)),
        heap_bytes: bytes_of(row.get(2)),
        index_bytes: bytes_of(row.get(3)),
        row_estimate: row.get(4),
        dead_tuples: row.get(5),
        last_autovacuum: row.get(6),
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use postgres::error::SqlState;
    use postgres::{Config as PostgresConfig, NoTls};
    use r2d2::Pool;
    use r2d2_postgres::PostgresConnectionManager;
    use testcontainers::runners::SyncRunner;
    use testcontainers_modules::postgres::Postgres;

    use super::{PostgresDatabaseStorageRepository, is_permission_denied};
    use crate::core::domain::database_storage::repository_port::StorageFootprintReader;

    /// A pool over a throw-away Postgres container (the stock
    /// `postgres`/`postgres`/`postgres` credentials of the test image).
    fn test_pool() -> (testcontainers::Container<Postgres>, super::PgPool) {
        let container = Postgres::default().start().unwrap();
        let port = container.get_host_port_ipv4(5432).unwrap();
        let url = format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres");
        let config = PostgresConfig::from_str(&url).unwrap();
        let manager = PostgresConnectionManager::new(config, NoTls);
        let pool = Pool::builder().max_size(1).build(manager).unwrap();
        (container, pool)
    }

    #[test]
    fn reports_the_database_total_and_every_user_table_biggest_first() {
        let (_container, pool) = test_pool();
        {
            let mut client = pool.get().unwrap();
            client
                .batch_execute(
                    "CREATE TABLE measurements (id bigserial PRIMARY KEY, value integer NOT NULL);
                     CREATE INDEX measurements_value_idx ON measurements (value);
                     INSERT INTO measurements (value)
                         SELECT generate_series(1, 500);
                     CREATE TABLE assets (id bigserial PRIMARY KEY);
                     ANALYZE measurements;
                     ANALYZE assets;",
                )
                .unwrap();
        }

        let footprint = PostgresDatabaseStorageRepository::new(&pool)
            .footprint()
            .unwrap();

        assert!(footprint.database_bytes > 0, "the database has a size");

        let measurements = footprint
            .tables
            .iter()
            .find(|table| table.name == "measurements")
            .expect("measurements must be reported");
        assert!(measurements.total_bytes > 0);
        assert!(measurements.heap_bytes > 0);
        assert!(
            measurements.index_bytes > 0,
            "the primary key and the value index occupy space"
        );
        assert!(
            measurements.row_estimate >= 500,
            "ANALYZE recorded the 500 rows, got {}",
            measurements.row_estimate
        );
        assert!(
            footprint.tables.iter().any(|table| table.name == "assets"),
            "every user table is reported, not only the biggest one"
        );

        let sizes: Vec<u64> = footprint
            .tables
            .iter()
            .map(|table| table.total_bytes)
            .collect();
        assert!(
            sizes.windows(2).all(|pair| pair[0] >= pair[1]),
            "tables are ordered biggest first: {sizes:?}"
        );
        assert!(footprint.table_bytes() >= measurements.total_bytes);
    }

    #[test]
    fn only_an_insufficient_privilege_is_treated_as_unavailable() {
        let insufficient_privilege = SqlState::INSUFFICIENT_PRIVILEGE;
        let undefined_table = SqlState::UNDEFINED_TABLE;

        assert!(is_permission_denied(Some(&insufficient_privilege)));
        assert!(!is_permission_denied(Some(&undefined_table)));
        assert!(!is_permission_denied(None));
    }
}
