//! Driven port for the migration runner and the observer its steps report to.
//!
//! The window orchestration lives in `MaintenanceService` (application layer);
//! the driven adapter (`RefineryMigrationRunner`) owns the database connection
//! and refinery. Keeping the seam explicit makes the failure path testable
//! without a database: a fake runner can fail a step and the test asserts that
//! the window stays active, the step is `Failed` and the gate keeps answering
//! 503.

use std::time::Duration;

use crate::core::domain::error::DomainError;

/// Notified around every migration step. `step_failed` receives the actual
/// error so the window (and the log) can name why the step failed.
///
/// Two out-of-band notifications close the gaps between "the window was
/// planned" and "refinery yielded a step":
///
/// - [`reconciled_applied`](MigrationObserver::reconciled_applied) is called
///   once under the migration lock with every migration already recorded as
///   applied, so a window planned from an earlier read can mark the steps
///   another instance completed in the meantime as done;
/// - [`run_failed`](MigrationObserver::run_failed) is called when the run dies
///   before a step is known (connect, advisory lock, applied-migrations read),
///   so the first unfinished step is reported failed instead of pending.
pub trait MigrationObserver {
    fn step_started(&mut self, name: &str, remaining: usize);
    fn step_completed(&mut self, name: &str, took: Duration);
    fn step_failed(&mut self, name: &str, error: &DomainError);

    fn reconciled_applied(&mut self, _applied: &[String]) {}

    fn run_failed(&mut self, _error: &DomainError) {}
}

/// Applies the pending database migrations. `pending_steps` is called before
/// the HTTP listener binds (to plan the window) and `run_pending` later, on a
/// dedicated connection.
pub trait MigrationRunner: Send + Sync {
    fn pending_steps(&self) -> Result<Vec<String>, DomainError>;
    fn run_pending(&self, observer: &mut dyn MigrationObserver)
    -> Result<Vec<String>, DomainError>;
}
