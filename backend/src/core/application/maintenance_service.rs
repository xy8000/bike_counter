//! In-process writer of the maintenance window.
//!
//! A maintenance window is single-process by definition: if the process is gone
//! the window is over. The migration runner and the 2 s heartbeat both hold the
//! same `Arc<MaintenanceService>`; the HTTP gate reads it through
//! [`MaintenanceStatusPort`].
//!
//! All transitions are forwarded to the pure aggregate under one mutex, so the
//! gate never observes a half-applied transition (e.g. two running steps).

use std::sync::{Mutex, PoisonError};

use chrono::Utc;

use crate::core::domain::error::DomainError;
use crate::core::domain::maintenance::{
    MaintenanceError, MaintenanceStatusPort, MaintenanceView, MaintenanceWindow, MigrationObserver,
    MigrationRunner,
};

/// The shared maintenance state.
pub struct MaintenanceService {
    window: Mutex<MaintenanceWindow>,
}

impl MaintenanceService {
    /// Plans a window over the given steps (execution order). The window is
    /// active immediately.
    pub fn plan(steps: Vec<String>) -> Result<Self, MaintenanceError> {
        Ok(Self {
            window: Mutex::new(MaintenanceWindow::plan(steps)?),
        })
    }

    /// A finished, empty window (the steady-state baseline used by tests).
    #[cfg(test)]
    pub fn idle() -> Self {
        Self {
            window: Mutex::new(MaintenanceWindow::idle()),
        }
    }

    pub fn begin_step(&self, name: &str) -> Result<(), MaintenanceError> {
        self.with_window(|window| window.mark_running(name, Utc::now()))
    }

    pub fn complete_step(&self, name: &str) -> Result<(), MaintenanceError> {
        self.with_window(|window| window.mark_done(name, Utc::now()))
    }

    pub fn fail_step(&self, name: &str) -> Result<(), MaintenanceError> {
        self.with_window(|window| window.mark_failed(name, Utc::now()))
    }

    /// Reconciles planned steps that the run found already applied under the
    /// migration lock (another instance won the race between the pre-lock plan
    /// and the run). Returns how many steps were marked done.
    pub fn reconcile_applied(&self, applied: &[String]) -> usize {
        let mut window = self.lock();
        let now = Utc::now();
        applied
            .iter()
            .filter(|name| window.mark_already_applied(name, now))
            .count()
    }

    /// Fails the first step that is not done yet and returns its name.
    ///
    /// Used when the run dies before it can name a step (connect, advisory
    /// lock, applied-migrations read): without it the page would show the whole
    /// list as pending for the 30 s grace period even though the run already
    /// failed.
    pub fn fail_first_unfinished(&self) -> Option<String> {
        match self.with_window(|window| window.fail_first_unfinished(Utc::now())) {
            Ok(name) => name,
            Err(error) => {
                tracing::error!(%error, "could not mark the first unfinished step failed");
                None
            }
        }
    }

    /// Records a successful database round trip for the running step.
    pub fn validate(&self) {
        let mut window = self.lock();
        window.validate(Utc::now());
    }

    /// Ends the window after the services have been published.
    pub fn finish(&self) -> Result<(), MaintenanceError> {
        self.with_window(|window| window.finish(Utc::now()))
    }

    /// Runs the pending migrations through `runner`, keeping the window in step
    /// with every transition.
    ///
    /// On failure the failed step is recorded with its error and the error is
    /// returned; the window deliberately stays active, so the gate keeps
    /// answering 503 (with the failed step visible) and the caller can exit
    /// non-zero instead of serving on a partial schema.
    pub fn run_migrations(&self, runner: &dyn MigrationRunner) -> Result<Vec<String>, DomainError> {
        tracing::info!("Starting DB-Migrations");
        let mut observer = WindowObserver { service: self };
        let result = runner.run_pending(&mut observer);
        match &result {
            Ok(applied) if applied.is_empty() => tracing::info!("DB-Migrations: not necessary"),
            Ok(applied) => tracing::info!("DB-Migrations: {} ... done", applied.join(", ")),
            Err(error) => tracing::error!("DB-Migrations failed: {error:?}"),
        }
        result
    }

    fn with_window<T>(
        &self,
        transition: impl FnOnce(&mut MaintenanceWindow) -> Result<T, MaintenanceError>,
    ) -> Result<T, MaintenanceError> {
        let mut window = self.lock();
        transition(&mut window)
    }

    /// A poisoned mutex only means a writer panicked; the window itself is
    /// still structurally valid (every transition is atomic under the lock),
    /// so the read side keeps working instead of taking the process down.
    fn lock(&self) -> std::sync::MutexGuard<'_, MaintenanceWindow> {
        self.window.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl MaintenanceStatusPort for MaintenanceService {
    fn current(&self) -> MaintenanceView {
        self.lock().view(Utc::now())
    }
}

/// Forwards every migration transition into the window and the structured log.
struct WindowObserver<'a> {
    service: &'a MaintenanceService,
}

impl MigrationObserver for WindowObserver<'_> {
    fn step_started(&mut self, name: &str, remaining: usize) {
        tracing::info!(name, pending = remaining, "maintenance step started");
        if let Err(error) = self.service.begin_step(name) {
            tracing::error!(name, %error, "maintenance step transition rejected");
        }
    }

    fn step_completed(&mut self, name: &str, took: std::time::Duration) {
        tracing::info!(
            name,
            took_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
            "maintenance step done"
        );
        if let Err(error) = self.service.complete_step(name) {
            tracing::error!(name, %error, "maintenance step transition rejected");
        }
    }

    fn step_failed(&mut self, name: &str, error: &DomainError) {
        tracing::error!(name, error = ?error, "maintenance step failed");
        if let Err(transition) = self.service.fail_step(name) {
            tracing::error!(name, %transition, "maintenance step transition rejected");
        }
    }

    fn reconciled_applied(&mut self, applied: &[String]) {
        let reconciled = self.service.reconcile_applied(applied);
        if reconciled > 0 {
            tracing::info!(
                reconciled,
                "maintenance steps reconciled from migrations already applied under the lock"
            );
        }
    }

    fn run_failed(&mut self, error: &DomainError) {
        match self.service.fail_first_unfinished() {
            Some(name) => tracing::error!(
                name,
                error = ?error,
                "maintenance step failed before it started"
            ),
            None => tracing::error!(
                error = ?error,
                "maintenance run failed after every step was done"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MaintenanceService;
    use crate::core::domain::error::DomainError;
    use crate::core::domain::maintenance::{
        MaintenanceStatusPort, MigrationObserver, MigrationRunner,
    };

    #[test]
    fn the_idle_service_reports_an_inactive_window() {
        assert!(!MaintenanceService::idle().current().active);
    }

    #[test]
    fn transitions_are_visible_through_the_port() {
        let service = MaintenanceService::plan(vec![
            "connect".to_string(),
            "V33__measurements_id_bigint".to_string(),
        ])
        .unwrap();

        service.begin_step("connect").unwrap();
        service.complete_step("connect").unwrap();
        service.begin_step("V33__measurements_id_bigint").unwrap();
        service.validate();

        let view = service.current();
        assert!(view.active);
        assert_eq!(view.steps[1].status, "running");
        assert!(view.steps[1].last_validated_at.is_some());
    }

    #[test]
    fn a_finished_service_reports_inactive() {
        let service = MaintenanceService::plan(vec!["connect".to_string()]).unwrap();
        service.begin_step("connect").unwrap();
        service.complete_step("connect").unwrap();
        service.finish().unwrap();

        assert!(!service.current().active);
    }

    /// A migrator that fails its only step, the way a broken migration does.
    struct FailingRunner;

    impl MigrationRunner for FailingRunner {
        fn pending_steps(&self) -> Result<Vec<String>, DomainError> {
            Ok(vec!["V33__broken".to_string()])
        }

        fn run_pending(
            &self,
            observer: &mut dyn MigrationObserver,
        ) -> Result<Vec<String>, DomainError> {
            observer.step_started("V33__broken", 0);
            let error = DomainError::Database("syntax error at or near ALTER".to_string());
            observer.step_failed("V33__broken", &error);
            Err(error)
        }
    }

    #[test]
    fn a_failed_migration_keeps_the_window_active_and_marks_the_step_failed() {
        let service =
            MaintenanceService::plan(vec!["connect".to_string(), "V33__broken".to_string()])
                .unwrap();
        service.begin_step("connect").unwrap();
        service.complete_step("connect").unwrap();

        let error = service.run_migrations(&FailingRunner).unwrap_err();
        assert!(matches!(error, DomainError::Database(_)));

        let view = service.current();
        assert!(view.active, "the gate must stay closed after a failure");
        assert_eq!(view.steps[1].status, "failed");
        assert!(view.steps[1].finished_at.is_some());
        assert!(
            service.finish().is_err(),
            "a failed window can never be finished"
        );
    }

    /// A migrator that dies before it can name a step: the connection, the
    /// advisory lock or the applied-migrations read failed.
    struct EarlyFailureRunner;

    impl MigrationRunner for EarlyFailureRunner {
        fn pending_steps(&self) -> Result<Vec<String>, DomainError> {
            Ok(vec!["V33__measurements_id_bigint".to_string()])
        }

        fn run_pending(
            &self,
            observer: &mut dyn MigrationObserver,
        ) -> Result<Vec<String>, DomainError> {
            let error = DomainError::Database("connection refused".to_string());
            observer.run_failed(&error);
            Err(error)
        }
    }

    #[test]
    fn a_run_that_dies_before_its_first_step_still_marks_a_step_failed() {
        let service = MaintenanceService::plan(vec![
            "connect".to_string(),
            "V33__measurements_id_bigint".to_string(),
        ])
        .unwrap();
        service.begin_step("connect").unwrap();
        service.complete_step("connect").unwrap();

        assert!(service.run_migrations(&EarlyFailureRunner).is_err());

        let view = service.current();
        assert!(view.active);
        assert_eq!(
            view.steps[1].status, "failed",
            "the page must not show the whole window as pending: {view:?}"
        );
        assert!(view.steps[1].finished_at.is_some());
    }

    #[test]
    fn migrations_applied_before_the_run_reconcile_the_plan_so_finish_succeeds() {
        let service = MaintenanceService::plan(vec![
            "connect".to_string(),
            "V33__measurements_id_bigint".to_string(),
        ])
        .unwrap();
        service.begin_step("connect").unwrap();
        service.complete_step("connect").unwrap();

        // The plan was read before the lock; by the time the run holds it, V33
        // is already applied (another instance won the race).
        let reconciled = service.reconcile_applied(&[
            "V12__older".to_string(),
            "V33__measurements_id_bigint".to_string(),
        ]);

        assert_eq!(reconciled, 1);
        assert_eq!(service.current().steps[1].status, "done");
        service
            .finish()
            .expect("a reconciled plan must not make finish fail");
    }
}
