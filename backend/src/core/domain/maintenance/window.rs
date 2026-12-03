//! Pure maintenance-window state machine.
//!
//! The window is a list of ordered steps plus two pieces of window state: when
//! it started and whether it has been finished. Each transition is a total
//! function that returns `Result`, so an illegal call cannot silently corrupt
//! what the gate reports:
//!
//! - at most one step is `Running`;
//! - a step can only run after every earlier step is `Done`;
//! - `Done`/`Failed` can only be reached from `Running`, except for
//!   [`MaintenanceWindow::mark_already_applied`], which reconciles a step that
//!   another run completed between planning and taking the migration lock;
//! - a failed step blocks every later transition until the process exits;
//! - `last_validated_at` is written **only** by [`MaintenanceWindow::validate`],
//!   because it means "a heartbeat round trip proved this step still valid".
//!   Starting or finishing a step does not validate it, so a freshly started
//!   step reads `null` until the first heartbeat;
//! - [`MaintenanceWindow::validate`] only ever moves `last_validated_at`
//!   forward, because it is fed by a real round trip to the database and a
//!   clock that jumps backwards must not make an old validation look fresh;
//! - the window stays `active` until [`MaintenanceWindow::finish`] is called
//!   after the services were published, not merely when the last step is done.

use std::fmt;

use chrono::{DateTime, Utc};

use crate::core::domain::maintenance::view::{MaintenanceStepView, MaintenanceView};

/// Lifecycle of a single migration step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl StepStatus {
    /// The wire representation used by `/api/v1/maintenance`.
    pub fn as_str(self) -> &'static str {
        match self {
            StepStatus::Pending => "pending",
            StepStatus::Running => "running",
            StepStatus::Done => "done",
            StepStatus::Failed => "failed",
        }
    }
}

/// One step of the window (a pending migration, or the synthetic `connect`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceStep {
    pub name: String,
    pub status: StepStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Last time a real database round trip proved this step is still valid.
    pub last_validated_at: Option<DateTime<Utc>>,
}

/// Every rejected transition of the state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceError {
    NoSteps,
    EmptyStepName,
    DuplicateStep(String),
    UnknownStep(String),
    AlreadyFinished,
    AnotherStepRunning(String),
    StepAlreadyStarted(String),
    StepNotRunning(String),
    PredecessorUnfinished(String),
    PreviousStepFailed(String),
    UnfinishedSteps,
}

impl fmt::Display for MaintenanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MaintenanceError::NoSteps => {
                write!(formatter, "a maintenance window needs at least one step")
            }
            MaintenanceError::EmptyStepName => write!(formatter, "step names must not be empty"),
            MaintenanceError::DuplicateStep(name) => {
                write!(formatter, "duplicate maintenance step '{name}'")
            }
            MaintenanceError::UnknownStep(name) => {
                write!(formatter, "unknown maintenance step '{name}'")
            }
            MaintenanceError::AlreadyFinished => {
                write!(formatter, "the maintenance window is already finished")
            }
            MaintenanceError::AnotherStepRunning(name) => {
                write!(formatter, "step '{name}' is already running")
            }
            MaintenanceError::StepAlreadyStarted(name) => {
                write!(formatter, "step '{name}' already started")
            }
            MaintenanceError::StepNotRunning(name) => {
                write!(formatter, "step '{name}' is not running")
            }
            MaintenanceError::PredecessorUnfinished(name) => {
                write!(formatter, "step '{name}' must finish first")
            }
            MaintenanceError::PreviousStepFailed(name) => {
                write!(formatter, "step '{name}' failed")
            }
            MaintenanceError::UnfinishedSteps => {
                write!(formatter, "not every maintenance step is done")
            }
        }
    }
}

impl std::error::Error for MaintenanceError {}

/// The aggregate: ordered steps plus the window lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceWindow {
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    finished: bool,
    steps: Vec<MaintenanceStep>,
}

impl MaintenanceWindow {
    /// Plans a window over `names`, in execution order. Every step starts
    /// `Pending`; the window is active immediately.
    pub fn plan(names: Vec<String>) -> Result<Self, MaintenanceError> {
        if names.is_empty() {
            return Err(MaintenanceError::NoSteps);
        }
        let mut steps = Vec::with_capacity(names.len());
        for name in names {
            if name.trim().is_empty() {
                return Err(MaintenanceError::EmptyStepName);
            }
            if steps.iter().any(|step: &MaintenanceStep| step.name == name) {
                return Err(MaintenanceError::DuplicateStep(name));
            }
            steps.push(MaintenanceStep {
                name,
                status: StepStatus::Pending,
                started_at: None,
                finished_at: None,
                last_validated_at: None,
            });
        }
        Ok(Self {
            started_at: None,
            finished_at: None,
            finished: false,
            steps,
        })
    }

    /// An already finished, empty window (the steady state, and what the HTTP
    /// tests use as the "no maintenance" baseline).
    #[cfg(test)]
    pub fn idle() -> Self {
        Self {
            started_at: None,
            finished_at: None,
            finished: true,
            steps: Vec::new(),
        }
    }

    /// `true` until [`finish`](Self::finish) is called.
    pub fn is_active(&self) -> bool {
        !self.finished
    }

    /// The step that is currently running, if any.
    pub fn current(&self) -> Option<&MaintenanceStep> {
        self.steps
            .iter()
            .find(|step| step.status == StepStatus::Running)
    }

    pub fn steps(&self) -> &[MaintenanceStep] {
        &self.steps
    }

    /// Marks `name` as running. Requires no other running step and every
    /// earlier step to be done.
    pub fn mark_running(&mut self, name: &str, now: DateTime<Utc>) -> Result<(), MaintenanceError> {
        self.ensure_active()?;
        if let Some(failed) = self
            .steps
            .iter()
            .find(|step| step.status == StepStatus::Failed)
        {
            return Err(MaintenanceError::PreviousStepFailed(failed.name.clone()));
        }
        if let Some(running) = self.current() {
            return Err(MaintenanceError::AnotherStepRunning(running.name.clone()));
        }
        let index = self.index_of(name)?;
        if self.steps[index].status != StepStatus::Pending {
            return Err(MaintenanceError::StepAlreadyStarted(name.to_string()));
        }
        if let Some(predecessor) = self.steps[..index]
            .iter()
            .find(|step| step.status != StepStatus::Done)
        {
            return Err(MaintenanceError::PredecessorUnfinished(
                predecessor.name.clone(),
            ));
        }
        let step = &mut self.steps[index];
        step.status = StepStatus::Running;
        step.started_at = Some(now);
        // Deliberately no `last_validated_at` stamp: starting a step proves
        // nothing about the database. Only `validate` (the heartbeat) may claim
        // "updated X s ago"; until the first round trip the page says so.
        if self.started_at.is_none() {
            self.started_at = Some(now);
        }
        Ok(())
    }

    /// Marks a running step as done and stamps its finish time.
    ///
    /// Does not touch `last_validated_at`: completeness is not a database round
    /// trip, so a step that was never validated stays unvalidated.
    pub fn mark_done(&mut self, name: &str, now: DateTime<Utc>) -> Result<(), MaintenanceError> {
        self.ensure_active()?;
        let index = self.index_of(name)?;
        if self.steps[index].status != StepStatus::Running {
            return Err(MaintenanceError::StepNotRunning(name.to_string()));
        }
        let step = &mut self.steps[index];
        step.status = StepStatus::Done;
        step.finished_at = Some(now);
        Ok(())
    }

    /// Marks a running step as failed. The window stays active (nothing may be
    /// served) and every later transition is rejected.
    pub fn mark_failed(&mut self, name: &str, now: DateTime<Utc>) -> Result<(), MaintenanceError> {
        self.ensure_active()?;
        let index = self.index_of(name)?;
        if self.steps[index].status != StepStatus::Running {
            return Err(MaintenanceError::StepNotRunning(name.to_string()));
        }
        let step = &mut self.steps[index];
        step.status = StepStatus::Failed;
        step.finished_at = Some(now);
        Ok(())
    }

    /// Reconciles a step that the run found already applied under the migration
    /// lock. The plan is read *before* the lock, so another instance may have
    /// applied one of the planned migrations in the gap; such a step was never
    /// run by this process and would otherwise stay `Pending` forever, which
    /// makes [`finish`](Self::finish) fail after the services were published.
    ///
    /// Only a `Pending` step moves to `Done`; a `Done` step is left alone and a
    /// running or failed step is a real state, not a stale plan. Unknown names
    /// are ignored because the runner reports every applied migration, most of
    /// which are not part of this window. Returns whether a step was reconciled.
    pub fn mark_already_applied(&mut self, name: &str, now: DateTime<Utc>) -> bool {
        let Some(index) = self.steps.iter().position(|step| step.name == name) else {
            return false;
        };
        let step = &mut self.steps[index];
        if step.status != StepStatus::Pending {
            return false;
        }
        step.status = StepStatus::Done;
        step.started_at = Some(now);
        step.finished_at = Some(now);
        true
    }

    /// Fails the first step that has not completed yet, without requiring it to
    /// be running: a run that dies before refinery yields its first migration
    /// (connect, advisory lock, applied-migrations read) must report a failed
    /// step instead of leaving the whole list `Pending` for the grace period.
    /// Returns the failed step's name, or `None` when every step is done.
    pub fn fail_first_unfinished(
        &mut self,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, MaintenanceError> {
        self.ensure_active()?;
        let Some(index) = self
            .steps
            .iter()
            .position(|step| step.status != StepStatus::Done)
        else {
            return Ok(None);
        };
        let step = &mut self.steps[index];
        let name = step.name.clone();
        step.status = StepStatus::Failed;
        step.finished_at = Some(now);
        Ok(Some(name))
    }

    /// Moves the running step's `last_validated_at` forward. A no-op between
    /// steps (the heartbeat may tick while the next step has not begun yet).
    /// Older timestamps are ignored so the value is monotonic.
    pub fn validate(&mut self, now: DateTime<Utc>) {
        if let Some(step) = self
            .steps
            .iter_mut()
            .find(|step| step.status == StepStatus::Running)
        {
            step.last_validated_at = Some(max_timestamp(step.last_validated_at, now));
        }
    }

    /// Ends the window. Only legal once every step is done — production calls it
    /// after the services are published, so the gate keeps short-circuiting
    /// through the construction gap.
    pub fn finish(&mut self, now: DateTime<Utc>) -> Result<(), MaintenanceError> {
        self.ensure_active()?;
        if self
            .steps
            .iter()
            .any(|step| step.status != StepStatus::Done)
        {
            return Err(MaintenanceError::UnfinishedSteps);
        }
        self.finished = true;
        self.finished_at = Some(now);
        Ok(())
    }

    /// The read model observed at `now`.
    pub fn view(&self, now: DateTime<Utc>) -> MaintenanceView {
        MaintenanceView {
            active: self.is_active(),
            started_at: self.started_at,
            observed_at: now,
            steps: self
                .steps()
                .iter()
                .map(|step| MaintenanceStepView {
                    name: step.name.clone(),
                    status: step.status.as_str(),
                    started_at: step.started_at,
                    finished_at: step.finished_at,
                    last_validated_at: step.last_validated_at,
                })
                .collect(),
        }
    }

    fn ensure_active(&self) -> Result<(), MaintenanceError> {
        if self.finished {
            return Err(MaintenanceError::AlreadyFinished);
        }
        Ok(())
    }

    fn index_of(&self, name: &str) -> Result<usize, MaintenanceError> {
        self.steps
            .iter()
            .position(|step| step.name == name)
            .ok_or_else(|| MaintenanceError::UnknownStep(name.to_string()))
    }
}

/// `max` for two optional timestamps, treating `None` as "never".
fn max_timestamp(current: Option<DateTime<Utc>>, candidate: DateTime<Utc>) -> DateTime<Utc> {
    match current {
        Some(current) if current > candidate => current,
        _ => candidate,
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeDelta, Utc};

    use super::{MaintenanceError, MaintenanceWindow, StepStatus};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-03T09:00:00Z")
            .expect("valid timestamp")
            .with_timezone(&Utc)
            + TimeDelta::seconds(seconds)
    }

    fn planned() -> MaintenanceWindow {
        MaintenanceWindow::plan(vec![
            "connect".to_string(),
            "V33__measurements_id_bigint".to_string(),
            "V34__measurements_id_swap".to_string(),
        ])
        .expect("a unique, non-empty plan")
    }

    #[test]
    fn a_plan_starts_active_with_every_step_pending() {
        let window = planned();

        assert!(window.is_active());
        assert_eq!(window.current(), None);
        assert_eq!(window.steps().len(), 3);
        assert!(
            window
                .steps()
                .iter()
                .all(|step| step.status == StepStatus::Pending)
        );
    }

    #[test]
    fn a_plan_rejects_empty_duplicate_or_unnamed_steps() {
        assert_eq!(
            MaintenanceWindow::plan(Vec::new()).unwrap_err(),
            MaintenanceError::NoSteps
        );
        assert_eq!(
            MaintenanceWindow::plan(vec!["connect".to_string(), " ".to_string()]).unwrap_err(),
            MaintenanceError::EmptyStepName
        );
        assert_eq!(
            MaintenanceWindow::plan(vec!["connect".to_string(), "connect".to_string()])
                .unwrap_err(),
            MaintenanceError::DuplicateStep("connect".to_string())
        );
    }

    #[test]
    fn the_first_running_step_starts_the_window_and_becomes_current() {
        let mut window = planned();

        window.mark_running("connect", at(10)).unwrap();

        assert_eq!(window.view(at(10)).started_at, Some(at(10)));
        let current = window.current().expect("a running step");
        assert_eq!(current.name, "connect");
        assert_eq!(current.started_at, Some(at(10)));
        // Starting a step is not a database round trip: the page must show
        // "waiting for the first check" until the heartbeat validates it.
        assert_eq!(current.last_validated_at, None);

        window.validate(at(12));
        assert_eq!(window.current().unwrap().last_validated_at, Some(at(12)));
    }

    #[test]
    fn only_one_step_can_run_at_a_time() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();

        assert_eq!(
            window.mark_running("V33__measurements_id_bigint", at(1)),
            Err(MaintenanceError::AnotherStepRunning("connect".to_string()))
        );
    }

    #[test]
    fn a_step_cannot_start_before_its_predecessor_is_done() {
        let mut window = planned();

        assert_eq!(
            window.mark_running("V33__measurements_id_bigint", at(1)),
            Err(MaintenanceError::PredecessorUnfinished(
                "connect".to_string()
            ))
        );
        assert_eq!(
            window.mark_running("nope", at(1)),
            Err(MaintenanceError::UnknownStep("nope".to_string()))
        );
    }

    #[test]
    fn a_step_cannot_be_done_before_it_ran() {
        let mut window = planned();

        assert_eq!(
            window.mark_done("connect", at(1)),
            Err(MaintenanceError::StepNotRunning("connect".to_string()))
        );
    }

    #[test]
    fn done_advances_to_the_next_step_and_stamps_the_finish() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(2)).unwrap();

        assert_eq!(window.current(), None);
        let connect = &window.steps()[0];
        assert_eq!(connect.status, StepStatus::Done);
        assert_eq!(connect.finished_at, Some(at(2)));
        assert_eq!(
            connect.last_validated_at, None,
            "completing a step is not a database round trip"
        );

        window
            .mark_running("V33__measurements_id_bigint", at(3))
            .unwrap();
        assert_eq!(
            window.current().map(|step| step.name.as_str()),
            Some("V33__measurements_id_bigint")
        );
    }

    #[test]
    fn validation_moves_last_validated_forward_and_never_backwards() {
        let mut window = planned();
        window.mark_running("connect", at(10)).unwrap();

        window.validate(at(12));
        assert_eq!(window.current().unwrap().last_validated_at, Some(at(12)));

        // A clock that jumped backwards must not make the step look stale/fresh
        // again; the newer observation wins.
        window.validate(at(5));
        assert_eq!(window.current().unwrap().last_validated_at, Some(at(12)));
    }

    #[test]
    fn validation_does_nothing_between_steps() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(1)).unwrap();

        window.validate(at(2));
        assert_eq!(
            window.steps()[0].last_validated_at,
            None,
            "a done step that was never validated stays unvalidated"
        );
    }

    #[test]
    fn only_validate_writes_last_validated_at() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(1)).unwrap();
        window
            .mark_running("V33__measurements_id_bigint", at(2))
            .unwrap();

        assert!(
            window
                .steps()
                .iter()
                .all(|step| step.last_validated_at.is_none())
        );

        window.validate(at(4));
        assert_eq!(window.steps()[1].last_validated_at, Some(at(4)));
        assert_eq!(
            window.steps()[0].last_validated_at,
            None,
            "validation only touches the running step"
        );
    }

    #[test]
    fn an_already_applied_step_is_reconciled_to_done() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(1)).unwrap();

        // Another instance applied the migration between the pre-lock plan and
        // the run: the step never runs here but must be done, or finish()
        // fails after the services were published.
        assert!(window.mark_already_applied("V33__measurements_id_bigint", at(2)));
        assert!(window.mark_already_applied("V34__measurements_id_swap", at(3)));
        assert!(
            !window.mark_already_applied("V99__not_in_the_plan", at(3)),
            "unknown names are ignored"
        );
        assert_eq!(window.steps()[1].status, StepStatus::Done);
        assert_eq!(window.steps()[2].status, StepStatus::Done);

        window
            .finish(at(4))
            .expect("a reconciled window can finish");
        assert!(!window.is_active());
    }

    #[test]
    fn reconciliation_never_rewrites_a_running_step() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();

        assert!(!window.mark_already_applied("connect", at(1)));
        assert_eq!(window.steps()[0].status, StepStatus::Running);
    }

    #[test]
    fn the_first_unfinished_step_can_be_failed_before_it_runs() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(1)).unwrap();

        assert_eq!(
            window.fail_first_unfinished(at(2)).unwrap().as_deref(),
            Some("V33__measurements_id_bigint")
        );
        assert_eq!(window.steps()[1].status, StepStatus::Failed);
        assert_eq!(window.steps()[1].finished_at, Some(at(2)));
        assert!(window.finish(at(3)).is_err());
    }

    #[test]
    fn failing_the_first_unfinished_step_is_a_no_op_when_all_are_done() {
        let mut window = planned();
        for (index, name) in [
            "connect",
            "V33__measurements_id_bigint",
            "V34__measurements_id_swap",
        ]
        .iter()
        .enumerate()
        {
            window.mark_running(name, at(index as i64)).unwrap();
            window.mark_done(name, at(index as i64 + 1)).unwrap();
        }

        assert_eq!(window.fail_first_unfinished(at(9)).unwrap(), None);
    }

    #[test]
    fn a_failed_step_blocks_every_later_transition_and_never_finishes() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(1)).unwrap();
        window
            .mark_running("V33__measurements_id_bigint", at(2))
            .unwrap();
        window
            .mark_failed("V33__measurements_id_bigint", at(3))
            .unwrap();

        assert_eq!(window.steps()[1].status, StepStatus::Failed);
        assert_eq!(
            window.mark_running("V34__measurements_id_swap", at(4)),
            Err(MaintenanceError::PreviousStepFailed(
                "V33__measurements_id_bigint".to_string()
            ))
        );
        assert_eq!(window.finish(at(4)), Err(MaintenanceError::UnfinishedSteps));
        assert!(window.is_active());
    }

    #[test]
    fn finishing_requires_every_step_done() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();

        assert_eq!(window.finish(at(1)), Err(MaintenanceError::UnfinishedSteps));
        assert!(window.is_active());

        window.mark_done("connect", at(2)).unwrap();
        window
            .mark_running("V33__measurements_id_bigint", at(3))
            .unwrap();
        window
            .mark_done("V33__measurements_id_bigint", at(4))
            .unwrap();
        window
            .mark_running("V34__measurements_id_swap", at(5))
            .unwrap();
        window
            .mark_done("V34__measurements_id_swap", at(6))
            .unwrap();
        window.finish(at(7)).unwrap();

        assert!(!window.is_active());
        assert_eq!(window.finish(at(8)), Err(MaintenanceError::AlreadyFinished));
    }

    #[test]
    fn the_view_reports_every_step_and_status() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(1)).unwrap();
        window
            .mark_running("V33__measurements_id_bigint", at(2))
            .unwrap();
        window.validate(at(4));

        let view = window.view(at(9));

        assert!(view.active);
        assert_eq!(view.started_at, Some(at(0)));
        assert_eq!(view.observed_at, at(9));
        let statuses: Vec<&str> = view.steps.iter().map(|step| step.status).collect();
        assert_eq!(statuses, vec!["done", "running", "pending"]);
        assert_eq!(view.steps[1].last_validated_at, Some(at(4)));
    }

    #[test]
    fn a_done_step_cannot_be_started_again_or_failed() {
        let mut window = planned();
        window.mark_running("connect", at(0)).unwrap();
        window.mark_done("connect", at(1)).unwrap();

        assert_eq!(
            window.mark_running("connect", at(2)),
            Err(MaintenanceError::StepAlreadyStarted("connect".to_string()))
        );
        assert_eq!(
            window.mark_failed("connect", at(2)),
            Err(MaintenanceError::StepNotRunning("connect".to_string()))
        );
    }

    #[test]
    fn every_error_variant_renders_a_message() {
        let errors = [
            MaintenanceError::NoSteps,
            MaintenanceError::EmptyStepName,
            MaintenanceError::DuplicateStep("V33".to_string()),
            MaintenanceError::UnknownStep("nope".to_string()),
            MaintenanceError::AlreadyFinished,
            MaintenanceError::AnotherStepRunning("connect".to_string()),
            MaintenanceError::StepAlreadyStarted("connect".to_string()),
            MaintenanceError::StepNotRunning("connect".to_string()),
            MaintenanceError::PredecessorUnfinished("connect".to_string()),
            MaintenanceError::PreviousStepFailed("V33".to_string()),
            MaintenanceError::UnfinishedSteps,
        ];
        for error in errors {
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn the_idle_window_is_finished_and_empty() {
        let window = MaintenanceWindow::idle();
        let view = window.view(at(1));

        assert!(!view.active);
        assert!(view.steps.is_empty());
        assert_eq!(view.started_at, None);
    }
}
