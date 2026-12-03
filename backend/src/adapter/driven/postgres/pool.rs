//! Shared synchronous PostgreSQL connection pool.
//!
//! Single source of truth for Postgres connections and migrations. The
//! synchronous `postgres` client must only be used from a blocking context
//! (`spawn_blocking`), matching the other driven repositories. All five
//! repositories and the health check borrow connections from this one pool,
//! so independent operations can run concurrently instead of being serialized
//! behind a per-repository `Mutex<Client>`.
//!
//! [`db_error`] is the single place that turns a database-layer error into a
//! human-readable message: see its doc comment for why the repositories must
//! never map a [`postgres::Error`] with `to_string()`.

use std::str::FromStr;

use postgres::{Config as PostgresConfig, NoTls};
use r2d2::Pool;
use r2d2_postgres::PostgresConnectionManager;
use refinery::Migrate;
use refinery::embed_migrations;

use crate::core::domain::configuration::configuration::value_objects::{
    DatabaseConfiguration, DatabasePoolConfiguration,
};
use crate::core::domain::error::DomainError;
use crate::core::domain::maintenance::{MigrationObserver, MigrationRunner};

embed_migrations!("migrations");

/// Shared synchronous Postgres connection pool.
pub type PgPool = Pool<PostgresConnectionManager<NoTls>>;

/// Attempts for the initial (migration) connection: a ~30 s window with the 1 s
/// delay below. Bounded on purpose, so a genuinely broken database still fails
/// the deployment instead of hanging forever.
///
/// Why it exists: with a fresh database volume Postgres runs
/// `docker-entrypoint-initdb.d` (the e2e seed) on a temporary server and then
/// restarts it. `pg_isready` reports healthy during that window, so the backend
/// can connect once and lose the connection when the real server starts — which
/// used to abort startup and made `docker compose up` give up on the exited
/// dependency.
const INITIAL_CONNECT_ATTEMPTS: u32 = 30;
/// Delay between the initial connection attempts.
const INITIAL_CONNECT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// Builds the shared pool with the default capacity and timeouts.
///
/// Production wiring passes the configured pool settings through
/// [`create_pool_only`]; the repository tests use the defaults.
#[cfg(test)]
pub fn create_pool(configuration: &DatabaseConfiguration) -> Result<PgPool, DomainError> {
    let pool = create_pool_only(configuration, &DatabasePoolConfiguration::default())?;
    run_pending_migrations(configuration, &mut NoopObserver)?;
    Ok(pool)
}

/// Migration observer for the repository tests: they only care that the schema
/// is migrated, not about progress.
#[cfg(test)]
struct NoopObserver;

#[cfg(test)]
impl MigrationObserver for NoopObserver {
    fn step_started(&mut self, _name: &str, _remaining: usize) {}
    fn step_completed(&mut self, _name: &str, _took: std::time::Duration) {}
    fn step_failed(&mut self, _name: &str, _error: &DomainError) {}
}

/// Builds the shared pool with explicit capacity and timeouts **without**
/// running migrations.
///
/// The startup path creates the pool first, binds the HTTP listener and only
/// then runs the migrations: while they run the maintenance gate answers every
/// data route with a 503 instead of leaving the port closed.
///
/// The initial connection keeps the bounded retry window the migration
/// connection used to provide, so a fresh database volume that is still
/// re-initializing does not abort startup.
pub fn create_pool_only(
    configuration: &DatabaseConfiguration,
    pool_configuration: &DatabasePoolConfiguration,
) -> Result<PgPool, DomainError> {
    let mut config = connection_config(configuration)?;
    // Validate connectivity with the same bounded retry the migration
    // connection used to provide; the pool itself would give up after a single
    // connection timeout.
    drop(connect_with_retry(&config)?);

    // Applied to every pooled connection only, after the probe above has been
    // closed.
    config.options(&format!(
        "-c statement_timeout={}",
        pool_configuration.statement_timeout_millis()
    ));

    let manager = PostgresConnectionManager::new(config, NoTls);
    // min_idle(1) pre-warms a single connection but lets the pool grow on
    // demand up to max_size, instead of eagerly opening every connection.
    Pool::builder()
        .max_size(pool_configuration.max_size())
        .min_idle(Some(1))
        .connection_timeout(pool_configuration.connection_timeout())
        .build(manager)
        .map_err(|error| DomainError::Database(db_error(&error)))
}

/// The version-qualified identity of a migration, e.g. `V33__measurements_id_bigint`.
///
/// Refinery's bare `name()` omits the version, so two migrations that share a
/// file name would produce duplicate window steps (and `MaintenanceWindow::plan`
/// rejects duplicates). The version is refinery's identity for a migration, so
/// the step key carries it and every observer/reconciliation callback speaks
/// the same version-qualified name.
fn migration_step_name(migration: &refinery::Migration) -> String {
    migration.to_string()
}

/// The names of the migrations that are not applied yet, in execution order.
///
/// Connects with the bounded retry window (no statement timeout: the migration
/// connection must be allowed to run a long backfill). Used before the listener
/// binds, so the maintenance page can name the steps from the first request.
pub fn pending_migration_names(
    configuration: &DatabaseConfiguration,
) -> Result<Vec<String>, DomainError> {
    let mut client = connect_with_retry(&connection_config(configuration)?)?;
    let applied_versions = applied_migration_versions(&mut client)?;
    // `get_migrations` returns the embedded path order; refinery executes by
    // numeric version. Always sort so the planned names match `run_iter`.
    let mut pending: Vec<refinery::Migration> = migrations::runner()
        .get_migrations()
        .iter()
        .filter(|migration| !applied_versions.contains(&migration.version()))
        .cloned()
        .collect();
    pending.sort_by_key(|migration| migration.version());
    Ok(pending
        .into_iter()
        .map(|migration| migration_step_name(&migration))
        .collect())
}

/// Refinery's default bookkeeping table (`DEFAULT_MIGRATION_TABLE_NAME` is not
/// re-exported by 0.10). The runner is always built with the default; this
/// constant is only used to create/read that table before the first migration.
const MIGRATIONS_TABLE: &str = "refinery_schema_history";

/// The versions already recorded in refinery's table.
///
/// `Migrate::get_applied_migrations` does not create the bookkeeping table, so a
/// fresh database would fail with `error getting applied migrations`.
/// `assert_migrations_table` is idempotent (`CREATE TABLE IF NOT EXISTS`) and is
/// exactly what refinery's own `get_unapplied_migrations` does before its first
/// query.
fn applied_migration_versions(
    client: &mut postgres::Client,
) -> Result<std::collections::HashSet<i32>, DomainError> {
    client
        .assert_migrations_table(MIGRATIONS_TABLE)
        .map_err(|error| DomainError::Database(db_error(&error)))?;
    let applied = migrations::runner()
        .get_applied_migrations(client)
        .map_err(|error| DomainError::Database(db_error(&error)))?;
    Ok(applied
        .iter()
        .map(|migration| migration.version())
        .collect())
}

/// Advisory-lock key for the whole migration run: the first eight bytes of the
/// application name as a big-endian `i64`.
///
/// Refinery 0.10 applies each migration in a transaction but does not take an
/// advisory lock of its own. The startup path holds this **session-level** lock
/// on the dedicated migration connection for the whole step list, so two
/// instances can never apply migrations concurrently. The lock is released
/// explicitly and, as a backstop, when the connection closes.
const MIGRATION_ADVISORY_LOCK_KEY: i64 = i64::from_be_bytes(*b"bike_ctr");

/// Applies every pending migration step by step on a dedicated connection (no
/// statement timeout, because a backfill or a table rewrite may legitimately run
/// for minutes; a 10 s `lock_timeout`, because waiting for a lock is never part
/// of the plan), holding the migration advisory lock for the entire run.
///
/// The `observer` is notified before the migration executes (so the maintenance
/// window shows the step that is actually running), after a successful step and
/// on failure with the actual error. Returns the names that were applied.
///
/// Refinery's `run_iter` yields each migration *after* applying it, which is
/// why the pending list is read first and the next step is announced before
/// pulling its migration from the iterator.
pub fn run_pending_migrations(
    configuration: &DatabaseConfiguration,
    observer: &mut dyn MigrationObserver,
) -> Result<Vec<String>, DomainError> {
    let mut config = match connection_config(configuration) {
        Ok(config) => config,
        Err(error) => {
            observer.run_failed(&error);
            return Err(error);
        }
    };
    // DDL in the window takes ACCESS EXCLUSIVE on `measurements`. Without a lock
    // timeout such a request queues behind any session that still holds a lock on
    // the table, and every later reader queues behind the request — one idle
    // transaction would freeze the table for the whole window while the
    // migration sits in `pg_locks`, apparently doing nothing. Ten seconds turns
    // that into a visible failure of the step, which the maintenance page names.
    //
    // Deliberately asymmetric with the pooled connections' statement_timeout:
    // waiting for a lock is never legitimate here, while the V34 heap rewrite is
    // legitimately minutes long. So only the lock wait is bounded; the statement
    // itself is not.
    config.options("-c lock_timeout=10s");
    let mut client = match connect_with_retry(&config) {
        Ok(client) => client,
        Err(error) => {
            // No step has started yet, but the run has failed: report the first
            // unfinished step as failed instead of leaving the page pending.
            observer.run_failed(&error);
            return Err(error);
        }
    };
    if let Err(error) = client.query_one(
        "SELECT pg_advisory_lock($1)",
        &[&MIGRATION_ADVISORY_LOCK_KEY],
    ) {
        let error = DomainError::Database(db_error(&error));
        observer.run_failed(&error);
        return Err(error);
    }

    let result = apply_pending(&mut client, observer);

    // Explicit unlock; closing the connection releases the session lock anyway,
    // so a failed unlock is not actionable.
    let _ = client.query_one(
        "SELECT pg_advisory_unlock($1)",
        &[&MIGRATION_ADVISORY_LOCK_KEY],
    );
    result
}

/// The locked half of [`run_pending_migrations`].
fn apply_pending(
    client: &mut postgres::Client,
    observer: &mut dyn MigrationObserver,
) -> Result<Vec<String>, DomainError> {
    let runner = migrations::runner();
    let applied_versions = match applied_migration_versions(client) {
        Ok(applied) => applied,
        Err(error) => {
            observer.run_failed(&error);
            return Err(error);
        }
    };
    // `get_migrations` returns the embedded path order; refinery executes by
    // numeric version (`verify_migrations` sorts), so sort here too.
    let mut pending: Vec<refinery::Migration> = runner
        .get_migrations()
        .iter()
        .filter(|migration| !applied_versions.contains(&migration.version()))
        .cloned()
        .collect();
    pending.sort_by_key(|migration| migration.version());

    // The window was planned from a read taken before this lock. Tell the
    // observer which migrations are already applied *now* so it can mark the
    // planned steps another instance completed in the gap as done; otherwise
    // `MaintenanceWindow::finish` would fail after the services were published
    // and the process would crash-loop.
    let applied_names: Vec<String> = runner
        .get_migrations()
        .iter()
        .filter(|migration| applied_versions.contains(&migration.version()))
        .map(migration_step_name)
        .collect();
    observer.reconciled_applied(&applied_names);

    let total = pending.len();

    let mut applied_now = Vec::with_capacity(total);
    let mut iterator = runner.run_iter(client);
    for (index, planned) in pending.iter().enumerate() {
        let name = migration_step_name(planned);
        observer.step_started(&name, total - index - 1);
        let started = std::time::Instant::now();
        match iterator.next() {
            Some(Ok(migration)) => {
                let applied_name = migration_step_name(&migration);
                if applied_name != name {
                    let error = DomainError::Database(format!(
                        "migration order mismatch: expected '{name}', applied '{applied_name}'"
                    ));
                    observer.step_failed(&name, &error);
                    return Err(error);
                }
                observer.step_completed(&name, started.elapsed());
                applied_now.push(name);
            }
            Some(Err(error)) => {
                let error = DomainError::Database(db_error(&error));
                observer.step_failed(&name, &error);
                return Err(error);
            }
            None => break,
        }
    }
    Ok(applied_now)
}

/// The production [`MigrationRunner`]: connects with retry, takes the migration
/// advisory lock and applies the pending migrations with refinery.
pub struct RefineryMigrationRunner {
    configuration: DatabaseConfiguration,
}

impl RefineryMigrationRunner {
    pub fn new(configuration: DatabaseConfiguration) -> Self {
        Self { configuration }
    }
}

impl MigrationRunner for RefineryMigrationRunner {
    fn pending_steps(&self) -> Result<Vec<String>, DomainError> {
        pending_migration_names(&self.configuration)
    }

    fn run_pending(
        &self,
        observer: &mut dyn MigrationObserver,
    ) -> Result<Vec<String>, DomainError> {
        run_pending_migrations(&self.configuration, observer)
    }
}

/// Base connection settings shared by the pool probe, the migration connection
/// and the pending-migration read. Deliberately **without** a statement
/// timeout; only the pooled connections get one.
fn connection_config(configuration: &DatabaseConfiguration) -> Result<PostgresConfig, DomainError> {
    let mut config = PostgresConfig::from_str(configuration.database_url())
        .map_err(|error| DomainError::Database(db_error(&error)))?;
    config.user(configuration.user());
    config.password(configuration.password());
    config.dbname(configuration.database_name());
    Ok(config)
}

/// Connects with a bounded retry window, so a database that is still starting or
/// re-initializing does not abort startup on the first refused connection.
fn connect_with_retry(config: &PostgresConfig) -> Result<postgres::Client, DomainError> {
    connect_with_retry_for(
        config,
        INITIAL_CONNECT_ATTEMPTS,
        INITIAL_CONNECT_RETRY_DELAY,
    )
}

/// [`connect_with_retry`] with an explicit budget, so the failure path is
/// testable without waiting out the production window.
fn connect_with_retry_for(
    config: &PostgresConfig,
    attempts: u32,
    delay: std::time::Duration,
) -> Result<postgres::Client, DomainError> {
    let mut last_error = None;
    for attempt in 1..=attempts {
        match config.connect(NoTls) {
            Ok(client) => return Ok(client),
            Err(error) => {
                tracing::warn!(
                    "Postgres is not reachable yet (attempt {attempt}/{attempts}): {}",
                    db_error(&error)
                );
                last_error = Some(error);
                if attempt < attempts {
                    std::thread::sleep(delay);
                }
            }
        }
    }
    Err(DomainError::Database(match last_error {
        Some(error) => db_error(&error),
        None => "no connection attempt was made".to_string(),
    }))
}

/// Renders a database-layer error for diagnostics.
///
/// The synchronous `postgres` crate re-exports `tokio_postgres::Error`, whose
/// `Display` impl for a server-side error is the literal `"db error"` (the
/// `Kind::Db` arm) — the actual PostgreSQL diagnostic (SQLSTATE, message,
/// constraint) is only reachable through [`postgres::Error::as_db_error`]. This
/// helper downcasts a [`postgres::Error`] and renders the SQLSTATE code plus the
/// message and, when present, the violated constraint / table / column / detail.
/// Any other error (a pool timeout, a connection failure, a migration error)
/// falls back to its `Display`, so the helper is safe to use for every
/// repository `map_err`.
pub(crate) fn db_error<E>(error: &E) -> String
where
    E: std::error::Error + 'static,
{
    if let Some(db) = (error as &dyn std::error::Error)
        .downcast_ref::<postgres::Error>()
        .and_then(postgres::Error::as_db_error)
    {
        let mut message = format!("{} (SQLSTATE {})", db.message(), db.code().code());
        for (label, value) in [
            ("constraint", db.constraint()),
            ("table", db.table()),
            ("column", db.column()),
            ("detail", db.detail()),
        ] {
            if let Some(value) = value {
                message.push_str(&format!("; {label} '{value}'"));
            }
        }
        return message;
    }
    error.to_string()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{connect_with_retry_for, db_error};
    use crate::core::domain::error::DomainError;

    /// A URL whose port is closed, so `connect` fails immediately.
    fn unreachable_config() -> postgres::Config {
        "postgres://postgres@127.0.0.1:1/postgres"
            .parse()
            .expect("valid connection string")
    }

    #[test]
    fn the_retry_reports_the_last_error_when_the_budget_is_exhausted() {
        match connect_with_retry_for(&unreachable_config(), 1, Duration::ZERO) {
            Err(DomainError::Database(message)) => {
                assert!(!message.is_empty(), "the error is rendered for diagnostics");
            }
            Err(other) => panic!("expected a database error, got {other:?}"),
            Ok(_) => panic!("a closed port must not produce a connection"),
        }
    }

    #[test]
    fn the_retry_reports_when_no_attempt_was_budgeted() {
        match connect_with_retry_for(&unreachable_config(), 0, Duration::ZERO) {
            Err(DomainError::Database(message)) => {
                assert_eq!(message, "no connection attempt was made");
            }
            Err(other) => panic!("expected a database error, got {other:?}"),
            Ok(_) => panic!("a zero-attempt budget must not connect"),
        }
    }

    #[test]
    fn db_error_falls_back_to_display_for_non_postgres_errors() {
        let error = std::io::Error::other("boom");
        assert_eq!(db_error(&error), "boom");
    }

    #[test]
    fn db_error_falls_back_for_postgres_errors_without_a_db_cause() {
        let error = <postgres::Config as std::str::FromStr>::from_str("not a connection string")
            .unwrap_err();
        assert_eq!(db_error(&error), "invalid connection string");
    }
}
