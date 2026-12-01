//! Application job runner that keeps the configured data sources up to date.
//!
//! Every run is tracked as a generic ShedLock-style job (see the `jobs` domain):
//! the type's `job_locks` row is claimed first, then a RUNNING job owned by this
//! instance is inserted and moved to FINISHED/FAILED/CANCELLED. Only one
//! instance may own a job type at a time; while a job is RUNNING (or
//! CANCELLATION_REQUESTED) it blocks other runs of the same type. A dedicated
//! heartbeat loop keeps the job fresh, and the periodic watcher reconciles stale
//! RUNNING jobs (see [`JobReconciliationService`]).

use std::str::FromStr;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::json;
use uuid::Uuid;

use super::job_heartbeat::JobHeartbeat;
use crate::core::application::data_import_service::{
    DataImportService, DataSourceImportPhase, DataSourceImportProgress, DataSourceRuntime,
};
use crate::core::domain::configuration::configuration::Configuration;
use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
use crate::core::domain::data_source::import_run::{DataImportRun, ImportRunFacts};
use crate::core::domain::data_source::import_run_port::DataImportRunRepository;
use crate::core::domain::data_source::provider_message::ProviderMessageSeverity;
use crate::core::domain::data_source::provider_message_port::ProviderMessageStore;
use crate::core::domain::data_source::repository_port::DataSourceRepository;
use crate::core::domain::data_source_analytics::DataSourceAnalyticsReadModelPort;
use crate::core::domain::error::DomainError;
use crate::core::domain::jobs::job::{Job, JobStatus};
use crate::core::domain::jobs::repository_port::JobRepository;
use crate::core::domain::jobs::scheduled_job_port::ScheduledJobPort;

/// The job type owned by this service.
pub const DATA_SOURCE_UPDATE_JOB_TYPE: &str = "data_source_update";
/// Human-readable name of the data-source update job.
pub const DATA_SOURCE_UPDATE_JOB_NAME: &str = "Data source update";

/// Job metadata key holding a source's running processed-measurement count (rows
/// read from the provider). Keys are grouped per data source by its UUID so the
/// counts of concurrently running sources never overwrite each other.
pub fn processed_measurements_key(data_source_id: DataSourceId) -> String {
    format!("{}_processed_measurements", data_source_id.0)
}

/// Job metadata key holding a source's running added-measurement count (rows
/// actually inserted), UUID-grouped like [`processed_measurements_key`].
pub fn added_measurements_key(data_source_id: DataSourceId) -> String {
    format!("{}_added_measurements", data_source_id.0)
}

/// Job metadata key holding the import phase a source is currently in (see
/// [`DataSourceImportPhase`]), UUID-grouped.
pub fn status_key(data_source_id: DataSourceId) -> String {
    format!("{}_status", data_source_id.0)
}

/// Minimum interval between live import-run progress writes. It matches the
/// frontend's import-history poll interval, so the table never lags behind and
/// a large import does not issue one write per provider batch.
const IMPORT_PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

pub struct DataSourceUpdateService {
    job_repository: Arc<dyn JobRepository + Send + Sync>,
    data_source_repository: Arc<dyn DataSourceRepository + Send + Sync>,
    import_run_repository: Arc<dyn DataImportRunRepository + Send + Sync>,
    data_import_service: Arc<DataImportService>,
    configuration: Arc<Configuration>,
    runtimes: Vec<DataSourceRuntime>,
    instance_id: Uuid,
    /// Used to snapshot the run's warning/error counts; `None` in unit tests.
    provider_message_store: Option<Arc<dyn ProviderMessageStore + Send + Sync>>,
    /// The per-source analytics read model refreshed at the end of a successful
    /// run (issue #67); `None` in runs that do not wire analytics.
    read_model: Option<Arc<dyn DataSourceAnalyticsReadModelPort + Send + Sync>>,
}

impl DataSourceUpdateService {
    pub fn new(
        job_repository: Arc<dyn JobRepository + Send + Sync>,
        data_source_repository: Arc<dyn DataSourceRepository + Send + Sync>,
        import_run_repository: Arc<dyn DataImportRunRepository + Send + Sync>,
        data_import_service: Arc<DataImportService>,
        configuration: Arc<Configuration>,
        runtimes: Vec<DataSourceRuntime>,
        instance_id: Uuid,
    ) -> Self {
        Self {
            job_repository,
            data_source_repository,
            import_run_repository,
            data_import_service,
            configuration,
            runtimes,
            instance_id,
            provider_message_store: None,
            read_model: None,
        }
    }

    /// Enables snapshotting the run's warning/error counts from the persisted
    /// provider messages (used by the real backend wiring).
    pub fn with_provider_message_store(
        mut self,
        store: Arc<dyn ProviderMessageStore + Send + Sync>,
    ) -> Self {
        self.provider_message_store = Some(store);
        self
    }

    /// Enables the per-source analytics read model that is refreshed after each
    /// successful source run (and invalidated after a failed/cancelled one).
    pub fn with_read_model(
        mut self,
        read_model: Arc<dyn DataSourceAnalyticsReadModelPort + Send + Sync>,
    ) -> Self {
        self.read_model = Some(read_model);
        self
    }

    /// Recomputes the source's analytics snapshot after its run was finalized.
    /// Best-effort: the numbers are a read model, so a failure is logged and the
    /// next detail read falls back to computing them itself — it must never fail
    /// an import that succeeded (same policy as the rollup refresh).
    fn preload_read_model(&self, data_source_id: DataSourceId, run_id: Uuid) {
        let Some(read_model) = &self.read_model else {
            return;
        };
        if let Err(error) = read_model.preload(data_source_id, run_id) {
            tracing::error!(
                "Failed to preload the analytics read model of {data_source_id:?} after run \
                 {run_id}: {error:?}"
            );
        }
    }

    /// Marks the source's stored analytics snapshot stale after an import that
    /// changed data without finishing cleanly. Best-effort, logged only.
    fn invalidate_read_model(&self, data_source_id: DataSourceId) {
        let Some(read_model) = &self.read_model else {
            return;
        };
        if let Err(error) = read_model.invalidate(data_source_id) {
            tracing::error!(
                "Failed to invalidate the analytics read model of {data_source_id:?}: {error:?}"
            );
        }
    }

    /// Decides whether the data-source update job should run now and executes
    /// it if so.
    ///
    /// The same always-on rule applies on every invocation (startup and cron
    /// ticks): run if the job has never succeeded or the last successful run is
    /// overdue (at least one scheduled cron trigger was missed since it
    /// finished). An active job (RUNNING or CANCELLATION_REQUESTED) always
    /// blocks: print a warning and do NOT start a second run. Stale RUNNING
    /// jobs are reconciled by the periodic watcher (see
    /// [`JobReconciliationService`]) so a crashed worker cannot block the type
    /// forever.
    pub fn run_if_due(&self) {
        let now = Utc::now();

        // A RUNNING (or cancellation-requested) job blocks a new run; the
        // periodic watcher reconciles stale ones (see JobReconciliationService).
        match self
            .job_repository
            .find_active_by_type(DATA_SOURCE_UPDATE_JOB_TYPE)
        {
            Ok(active) if !active.is_empty() => {
                let count = active.len();
                let ids = active
                    .iter()
                    .map(|job| job.id.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                tracing::info!(
                    "Data source update job is still active ({count} running/requesting: {ids}); \
                     skipping"
                );
                return;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::error!("Failed to check for an active data-source update job: {error:?}");
                return;
            }
        }

        // Run when the job has never succeeded or the last successful run is
        // overdue.
        match self
            .job_repository
            .find_last_finished_by_type(DATA_SOURCE_UPDATE_JOB_TYPE)
        {
            Ok(None) => {
                tracing::info!("Data source update job has never succeeded; running");
                self.execute(now);
            }
            Ok(Some(last)) => {
                if self.is_overdue(&last, now) {
                    tracing::info!(
                        "Data source update job is overdue (last run {} at {}); running",
                        last.id,
                        last.finished_at
                            .map(|ts| ts.to_rfc3339())
                            .unwrap_or_else(|| "unknown".to_string())
                    );
                    self.execute(now);
                }
            }
            Err(error) => {
                tracing::error!(
                    "Failed to check the last finished data-source update job: {error:?}"
                );
            }
        }
    }

    /// Whether the last successful run is overdue: the next scheduled cron
    /// trigger after its finish time has already passed.
    fn is_overdue(&self, last: &Job, now: DateTime<Utc>) -> bool {
        let schedule = match cron::Schedule::from_str(self.configuration.data_source_update_cron())
        {
            Ok(schedule) => schedule,
            // The configuration validates the cron expression at construction;
            // this is a defensive fallback.
            Err(_) => return false,
        };
        match last.finished_at.or(last.started_at) {
            Some(anchor) => schedule
                .after(&anchor)
                .next()
                .is_some_and(|next| next <= now),
            // A finished job without timestamps: treat as overdue.
            None => true,
        }
    }

    /// Runs one full data-source update as a job owned by this instance.
    fn execute(&self, now: DateTime<Utc>) {
        let interval = self
            .configuration
            .data_source_update_max_heartbeat_interval();
        let instance_id = self.instance_id;

        // 1. Claim the type's lock; only the winning instance proceeds.
        match self
            .job_repository
            .acquire(DATA_SOURCE_UPDATE_JOB_TYPE, instance_id, now + interval)
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::info!(
                    "Data source update is already active elsewhere (job_locks held); skipping"
                );
                return;
            }
            Err(error) => {
                tracing::error!("Failed to acquire the data source update lock: {error:?}");
                return;
            }
        }

        // 2. Record the RUNNING job owned by this instance.
        let job = Job::running(
            Uuid::new_v4(),
            DATA_SOURCE_UPDATE_JOB_NAME.to_string(),
            DATA_SOURCE_UPDATE_JOB_TYPE.to_string(),
            instance_id,
            now,
        );
        let job_id = job.id;
        let job_name = job.name.clone();
        if let Err(error) = self.job_repository.insert(job) {
            let _ = self
                .job_repository
                .release(DATA_SOURCE_UPDATE_JOB_TYPE, instance_id);
            tracing::error!(
                "Failed to record data-source update job {job_name} ({job_id}): {error:?}"
            );
            return;
        }
        tracing::info!("Data source update job {job_name} ({job_id}) started");

        // 3. A dedicated heartbeat loop keeps the job fresh on a fixed tick,
        //    independent of import-batch boundaries (a slow provider or a large
        //    page must not let the watcher treat the job as stale).
        let heartbeat = JobHeartbeat::start(
            self.job_repository.clone(),
            job_id,
            DATA_SOURCE_UPDATE_JOB_TYPE,
            instance_id,
            interval,
        );
        let outcome = self.run_updates(job_id);
        heartbeat.stop();

        // 4. Finalize based on the resulting status.
        self.finalize(job_id, &job_name, outcome);
    }

    /// Finalizes the job according to `outcome` and the current persisted status,
    /// then always releases the type's lock.
    fn finalize(&self, job_id: Uuid, job_name: &str, outcome: Result<(), DomainError>) {
        let status = self
            .job_repository
            .find_by_id(job_id)
            .ok()
            .flatten()
            .map(|job| job.status);
        match (outcome, status) {
            (_, Some(JobStatus::CancellationRequested)) | (_, Some(JobStatus::Cancelled)) => {
                match self.job_repository.mark_cancelled(job_id, Utc::now()) {
                    Ok(()) => {
                        tracing::info!("Data source update job {job_name} ({job_id}) cancelled")
                    }
                    Err(error) => tracing::error!(
                        "Could not finalize data-source update job {job_name} ({job_id}) as cancelled: {error:?}"
                    ),
                }
            }
            (Ok(()), _) => {
                if let Err(error) = self.job_repository.set_finished(job_id, Utc::now()) {
                    tracing::error!(
                        "Failed to finish data-source update job {job_name} ({job_id}): {error:?}"
                    );
                } else {
                    tracing::info!("Data source update job {job_name} ({job_id}) finished");
                }
            }
            (Err(error), _) => {
                let message = format!("{error:?}");
                if let Err(set_failed_error) =
                    self.job_repository.set_failed(job_id, Utc::now(), &message)
                {
                    tracing::error!(
                        "Failed to mark data-source update job {job_name} ({job_id}) as failed: {set_failed_error:?}"
                    );
                } else {
                    tracing::error!(
                        "Data source update job {job_name} ({job_id}) failed: {error:?}"
                    );
                }
            }
        }
        let _ = self
            .job_repository
            .release(DATA_SOURCE_UPDATE_JOB_TYPE, self.instance_id);
    }

    /// Updates **every configured data source in parallel**, one blocking thread
    /// per source, while keeping the aggregate job single. Each source runs
    /// through its source-level read ([`DataImportService::update_data_source`],
    /// which pages across the whole source via
    /// [`DataProvider::get_measurements_source`]). After every batch the run
    /// checkpoints the safe watermark into `imported_until` and honors a
    /// cancellation request, so an interrupted (cancelled/crash) run resumes
    /// instead of reprocessing.
    ///
    /// A cooperative cancellation stop returns `Ok` (a partial but valid
    /// success): the aggregate job is finalized as CANCELLED and the next
    /// scheduled run resumes from the checkpoint.
    ///
    /// All sources are started even when one fails. A **provider/data-source**
    /// failure is logged and does **not** fail the aggregate job (the failing
    /// source's own import run is recorded `FAILED`); only database /
    /// infrastructure errors fail it, summarizing every such source.
    fn run_updates(&self, job_id: Uuid) -> Result<(), DomainError> {
        // This method is invoked from a blocking context (the scheduler wraps
        // `run_if_due` in `spawn_blocking`), so spawning plain OS threads is safe
        // — no tokio worker thread is ever blocked. `std::thread::scope` joins
        // every worker before returning.
        let failures = std::thread::scope(|scope| {
            let handles: Vec<_> = self
                .runtimes
                .iter()
                .map(|runtime| {
                    let data_source = runtime.data_source_id;
                    scope.spawn(move || (data_source, self.update_one_source(job_id, runtime)))
                })
                .collect();

            let mut failures: Vec<(DataSourceId, DomainError)> = Vec::new();
            for handle in handles {
                match handle.join() {
                    Ok((_id, Ok(()))) => {}
                    Ok((id, Err(error))) => failures.push((id, error)),
                    Err(_) => failures.push((
                        DataSourceId(Uuid::nil()),
                        DomainError::Provider("data-source import thread panicked".to_string()),
                    )),
                }
            }
            failures
        });

        // A per-source provider failure (an upstream that migrated away, is
        // temporarily unreachable, or serves bad data) must not drag down the
        // whole update job. Log it and finish: the failing source's own import
        // run is already recorded FAILED, so it stays visible on the data-source
        // detail page. Database / infrastructure errors still fail the job.
        let mut fatal = Vec::new();
        for (id, error) in failures {
            if matches!(error, DomainError::Provider(_)) {
                tracing::error!("data source {id:?} update failed (provider): {error:?}");
            } else {
                fatal.push(format!("{id:?}: {error:?}"));
            }
        }
        if fatal.is_empty() {
            Ok(())
        } else {
            Err(DomainError::Provider(format!(
                "data source update failed ({} source(s)): {}",
                fatal.len(),
                fatal.join("; ")
            )))
        }
    }

    /// Persists a running import's live counters, throttled to
    /// [`IMPORT_PROGRESS_INTERVAL`]. Bookkeeping failures are logged only: a
    /// progress write must never abort the import itself.
    fn record_live_progress(
        &self,
        run_id: Uuid,
        data_source_id: DataSourceId,
        started_at: DateTime<Utc>,
        progress: DataSourceImportProgress,
        last_progress_at: &mut Option<std::time::Instant>,
    ) {
        if last_progress_at.is_some_and(|last| last.elapsed() < IMPORT_PROGRESS_INTERVAL) {
            return;
        }
        *last_progress_at = Some(std::time::Instant::now());

        let (warning_count, error_count) = match &self.provider_message_store {
            Some(store) => match (
                store.count_since(data_source_id, ProviderMessageSeverity::Warning, started_at),
                store.count_since(data_source_id, ProviderMessageSeverity::Error, started_at),
            ) {
                (Ok(warnings), Ok(errors)) => (warnings, errors),
                (warnings, errors) => {
                    tracing::error!(
                        "Failed to count provider messages for import run {run_id}: \
                         {warnings:?}/{errors:?}"
                    );
                    return;
                }
            },
            None => (0, 0),
        };

        let facts = ImportRunFacts {
            added_measurements: progress.added_measurements as i64,
            added_stations: progress.added_stations as i64,
            warning_count,
            error_count,
        };
        if let Err(error) = self.import_run_repository.update_progress(run_id, facts) {
            tracing::error!("Failed to update progress for import run {run_id}: {error:?}");
        }
    }

    /// Updates a single data source (one parallel worker): reads its
    /// `imported_until` anchor, records a per-source RUNNING [`DataImportRun`],
    /// pages through
    /// [`DataImportService::update_data_source_with_live_progress`] and finalizes
    /// the source (watermark/bounds/`last_updated_at`, import-run and per-source
    /// job-metadata status). While the run is in flight, its counters are
    /// persisted at most once per [`IMPORT_PROGRESS_INTERVAL`] so the Import jobs
    /// table can show live warnings, errors, new measurements and new stations.
    /// Any error is returned so the aggregate job fails while the other sources
    /// still finish.
    fn update_one_source(
        &self,
        job_id: Uuid,
        runtime: &DataSourceRuntime,
    ) -> Result<(), DomainError> {
        let data_source_id = runtime.data_source_id;
        let from = self
            .data_source_repository
            .find_by_id(data_source_id)?
            .and_then(|data_source| data_source.imported_until);

        // Record a per-source RUNNING run so the UI can show this source's
        // last-import status/duration. Recording failures are non-fatal (the
        // import itself is the point; the run bookkeeping is best-effort).
        let started_at = Utc::now();
        let run_id = Uuid::new_v4();
        if let Err(error) = self.import_run_repository.insert(&DataImportRun::start(
            run_id,
            data_source_id,
            Some(job_id),
            started_at,
        )) {
            tracing::error!("Failed to record import run {run_id}: {error:?}");
        }

        let mut last_progress_at: Option<std::time::Instant> = None;
        let result = self
            .data_import_service
            .update_data_source_with_live_progress(
                runtime,
                from,
                None,
                |processed, added, watermark| {
                    self.job_repository.update_metadata(
                        job_id,
                        &processed_measurements_key(data_source_id),
                        json!(processed),
                    )?;
                    self.job_repository.update_metadata(
                        job_id,
                        &added_measurements_key(data_source_id),
                        json!(added),
                    )?;
                    // Checkpoint the safe watermark after every batch: an
                    // interrupted run resumes from here.
                    if let Some(watermark) = watermark {
                        self.data_source_repository
                            .update_imported_until(data_source_id, watermark)?;
                    }
                    // Heartbeat + cancellation check at the sub-task boundary (after
                    // every batch) so a requested cancellation stops the run
                    // gracefully with its watermark already checkpointed.
                    self.check_cancellation(job_id)
                },
                |phase| {
                    self.job_repository.update_metadata(
                        job_id,
                        &status_key(data_source_id),
                        json!(phase.as_str()),
                    )
                },
                |progress| {
                    self.record_live_progress(
                        run_id,
                        data_source_id,
                        started_at,
                        progress,
                        &mut last_progress_at,
                    );
                    Ok(())
                },
            );

        // Snapshot the run's warning/error counters before finalizing so the
        // jobs overview can show them without re-deriving from provider
        // messages (which are only countable "since a timestamp").
        let (warning_count, error_count) = match &self.provider_message_store {
            Some(store) => (
                store.count_since(data_source_id, ProviderMessageSeverity::Warning, started_at)?,
                store.count_since(data_source_id, ProviderMessageSeverity::Error, started_at)?,
            ),
            None => (0, 0),
        };

        match result {
            Ok(update) => {
                // Per-source success marker only when the whole source was
                // actually caught up.
                if update.completed {
                    self.data_source_repository
                        .update_last_updated(data_source_id, Utc::now())?;
                }
                // A not-completed (deadline-limited) import is still recorded as
                // FINISHED on purpose: a partial batch succeeded, its watermark
                // is checkpointed and the next run resumes from there. It
                // therefore counts towards the successful-only average duration
                // of the source (see `list_page_by_data_source`).
                // Persist the run's earliest/latest measurement timestamps as
                // the source's measurement bounds (the data-source detail page
                // reads these instead of scanning the history).
                if update.first_measurement_timestamp.is_some()
                    || update.last_measurement_timestamp_bound.is_some()
                {
                    self.data_source_repository.update_measurement_bounds(
                        data_source_id,
                        update.first_measurement_timestamp,
                        update.last_measurement_timestamp_bound,
                    )?;
                }
                // The import returned: record the final per-source status
                // (best-effort, like the import-run bookkeeping).
                if let Err(error) = self.job_repository.update_metadata(
                    job_id,
                    &status_key(data_source_id),
                    json!(DataSourceImportPhase::Finished.as_str()),
                ) {
                    tracing::error!(
                        "Failed to record FINISHED status for {data_source_id:?}: {error:?}"
                    );
                }
                let facts = ImportRunFacts {
                    added_measurements: update.added_measurements as i64,
                    added_stations: update.added_stations as i64,
                    warning_count,
                    error_count,
                };
                if let Err(error) =
                    self.import_run_repository
                        .finish_with_facts(run_id, Utc::now(), facts)
                {
                    tracing::error!("Failed to finish import run {run_id}: {error:?}");
                }
                // The run is finalized (status, facts, bounds and success
                // marker written), so the aggregate snapshot it feeds can be
                // computed from its final numbers.
                self.preload_read_model(data_source_id, run_id);
                Ok(())
            }
            Err(DomainError::Cancelled) => {
                // Graceful cooperative stop: the watermark is already
                // checkpointed, so the per-source phase is recorded as finished
                // and the source does not appear stuck; the aggregate job itself
                // is finalized as CANCELLED by `execute`/`finalize`.
                //
                // The run must NOT be finished here: `finish()` stores status
                // FINISHED (and clears `failure_message`), which would put a
                // cancelled import into the successful bucket and pollute the
                // successful-only "average import duration". A cancelled run
                // therefore ends as FAILED with the explicit message "cancelled"
                // — same shape as the error arm below, and no new status value.
                if let Err(status_error) = self.job_repository.update_metadata(
                    job_id,
                    &status_key(data_source_id),
                    json!(DataSourceImportPhase::Finished.as_str()),
                ) {
                    tracing::error!(
                        "Failed to record FINISHED status for {data_source_id:?}: {status_error:?}"
                    );
                }
                let facts = ImportRunFacts {
                    warning_count,
                    error_count,
                    ..ImportRunFacts::default()
                };
                if let Err(run_error) = self.import_run_repository.fail_with_facts(
                    run_id,
                    Utc::now(),
                    "cancelled",
                    facts,
                ) {
                    tracing::error!("Failed to fail import run {run_id}: {run_error:?}");
                }
                // A cancelled import is not preloaded: it did not produce a
                // complete set of numbers. It may still have written rows, so
                // the stored snapshot is invalidated for the next read.
                self.invalidate_read_model(data_source_id);
                Ok(())
            }
            Err(error) => {
                let facts = ImportRunFacts {
                    warning_count,
                    error_count,
                    ..ImportRunFacts::default()
                };
                if let Err(run_error) = self.import_run_repository.fail_with_facts(
                    run_id,
                    Utc::now(),
                    &format!("{error:?}"),
                    facts,
                ) {
                    tracing::error!("Failed to fail import run {run_id}: {run_error:?}");
                }
                if let Err(status_error) = self.job_repository.update_metadata(
                    job_id,
                    &status_key(data_source_id),
                    json!(DataSourceImportPhase::Failed.as_str()),
                ) {
                    tracing::error!(
                        "Failed to record FAILED status for {data_source_id:?}: {status_error:?}"
                    );
                }
                // A failed run must not overwrite a good snapshot, but whatever
                // it wrote before failing makes the stored numbers suspect.
                self.invalidate_read_model(data_source_id);
                Err(error)
            }
        }
    }

    /// Heartbeats the job and returns [`DomainError::Cancelled`] when a
    /// cancellation was requested, so the batch loop stops gracefully.
    fn check_cancellation(&self, job_id: Uuid) -> Result<(), DomainError> {
        let now = Utc::now();
        let interval = self
            .configuration
            .data_source_update_max_heartbeat_interval();
        match self.job_repository.heartbeat(
            job_id,
            DATA_SOURCE_UPDATE_JOB_TYPE,
            self.instance_id,
            now,
            now + interval,
        ) {
            Ok(JobStatus::CancellationRequested) | Ok(JobStatus::Cancelled) => {
                Err(DomainError::Cancelled)
            }
            Ok(_) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

impl ScheduledJobPort for DataSourceUpdateService {
    fn run_if_due(&self) {
        self.run_if_due();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};

    use chrono::{DateTime, Duration, Utc};

    use super::*;
    use crate::core::domain::channels::channel::Channel;
    use crate::core::domain::channels::channel::value_objects as channel_vo;
    use crate::core::domain::channels::repository_port::ChannelRepository;
    use crate::core::domain::configuration::configuration::value_objects::{
        AssetStorageConfiguration, DatabaseConfiguration,
    };
    use crate::core::domain::configuration::configuration::{
        Configuration, DEFAULT_ASSET_CLEANUP_CRON, DEFAULT_DATA_SOURCE_UPDATE_CRON,
    };
    use crate::core::domain::counting_stations::counting_station::CountingStation;
    use crate::core::domain::counting_stations::counting_station::value_objects as station_vo;
    use crate::core::domain::counting_stations::repository_port::CountingStationRepository;
    use crate::core::domain::data_source::data_source::DataSource;
    use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
    use crate::core::domain::data_source::import_run::{DataImportRun, ImportRunStatus};
    use crate::core::domain::data_source::import_run_port::DataImportRunRepository;
    use crate::core::domain::data_source::provider_port::{
        ChannelRecord, CountingStationRecord, DataProvider, MeasurementRecord, ProviderError,
        SourceMeasurement, SourceMeasurementBatch,
    };
    use crate::core::domain::data_source::repository_port::DataSourceRepository;
    use crate::core::domain::health::HealthStatus;
    use crate::core::domain::jobs::job::JobStatus;
    use crate::core::domain::measurements::measurement::Measurement;
    use crate::core::domain::measurements::measurement::value_objects as measurement_vo;
    use crate::core::domain::measurements::repository_port::MeasurementRepository;

    const INSTANCE: Uuid = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_00B1);

    fn asset_storage() -> AssetStorageConfiguration {
        AssetStorageConfiguration::new(
            "http://garage:3900".to_string(),
            "garageadmin".to_string(),
            "garageadmin-secret".to_string(),
            "bike-counter-images".to_string(),
            "garage".to_string(),
        )
        .unwrap()
    }

    fn configuration() -> Configuration {
        configuration_with_cron(DEFAULT_DATA_SOURCE_UPDATE_CRON)
    }

    /// A configuration with an explicit data-source update cron, so tests can
    /// mirror a reported deployment's schedule.
    fn configuration_with_cron(cron: &str) -> Configuration {
        Configuration::new(
            DatabaseConfiguration::new(
                "postgres://localhost:5432".to_string(),
                "user".to_string(),
                "password".to_string(),
                "database".to_string(),
            )
            .unwrap(),
            Vec::new(),
            cron.to_string(),
            3600,
            asset_storage(),
            DEFAULT_ASSET_CLEANUP_CRON.to_string(),
            3600,
            crate::core::domain::configuration::configuration::value_objects::MapsConfiguration::new(
                crate::core::domain::configuration::configuration::DEFAULT_MAPS_UPDATE_CRON
                    .to_string(),
                7200,
                "latest".to_string(),
                "1.31.2".to_string(),
            )
            .unwrap(),
        )
        .unwrap()
    }

    fn station_record(external_id: &str) -> CountingStationRecord {
        CountingStationRecord {
            external_id: external_id.to_string(),
            name: format!("Station {external_id}"),
            description: "desc".to_string(),
            latitude: None,
            longitude: None,
            timezone: "Europe/Berlin".to_string(),
            image_sha256: None,
        }
    }

    fn channel_record(external_id: &str, station_external_id: &str) -> ChannelRecord {
        ChannelRecord {
            external_id: external_id.to_string(),
            counting_station_external_id: station_external_id.to_string(),
            name: format!("Channel {external_id}"),
            description: "desc".to_string(),
        }
    }

    fn measurement_record(value: i64, timestamp: DateTime<Utc>) -> MeasurementRecord {
        MeasurementRecord {
            value,
            timestamp,
            resolution_seconds: 3600,
            interval_end: None,
        }
    }

    /// An in-memory job repository that records the full lifecycle.
    struct MockJobRepository {
        jobs: Mutex<Vec<Job>>,
        locks: Mutex<HashMap<String, (Uuid, DateTime<Utc>)>>,
        fail_acquire: bool,
        fail_insert: bool,
        fail_find_running: bool,
        fail_find_last_finished: bool,
        fail_set_finished: bool,
        fail_set_failed: bool,
        fail_heartbeat: bool,
        fail_mark_cancelled: bool,
        fail_update_metadata_status: bool,
    }

    impl MockJobRepository {
        fn new(jobs: Vec<Job>) -> Self {
            Self {
                jobs: Mutex::new(jobs),
                locks: Mutex::new(HashMap::new()),
                fail_acquire: false,
                fail_insert: false,
                fail_find_running: false,
                fail_find_last_finished: false,
                fail_set_finished: false,
                fail_set_failed: false,
                fail_heartbeat: false,
                fail_mark_cancelled: false,
                fail_update_metadata_status: false,
            }
        }

        fn set_fail_acquire(&mut self, fail: bool) {
            self.fail_acquire = fail;
        }

        fn set_fail_insert(&mut self, fail: bool) {
            self.fail_insert = fail;
        }

        fn set_fail_find_running(&mut self, fail: bool) {
            self.fail_find_running = fail;
        }

        fn set_fail_find_last_finished(&mut self, fail: bool) {
            self.fail_find_last_finished = fail;
        }

        fn set_fail_set_finished(&mut self, fail: bool) {
            self.fail_set_finished = fail;
        }

        fn set_fail_set_failed(&mut self, fail: bool) {
            self.fail_set_failed = fail;
        }

        fn set_fail_heartbeat(&mut self, fail: bool) {
            self.fail_heartbeat = fail;
        }

        fn set_fail_mark_cancelled(&mut self, fail: bool) {
            self.fail_mark_cancelled = fail;
        }

        /// Fails `update_metadata` for the per-source status keys only (so the
        /// progress counters still succeed), exercising the best-effort status
        /// bookkeeping error paths.
        fn set_fail_update_metadata_status(&mut self, fail: bool) {
            self.fail_update_metadata_status = fail;
        }

        fn jobs(&self) -> Vec<Job> {
            self.jobs.lock().unwrap().clone()
        }
    }

    impl JobRepository for MockJobRepository {
        fn insert(&self, job: Job) -> Result<(), DomainError> {
            if self.fail_insert {
                return Err(DomainError::Database("insert failed".to_string()));
            }
            self.jobs.lock().unwrap().push(job);
            Ok(())
        }

        fn acquire(
            &self,
            job_type: &str,
            instance_id: Uuid,
            lock_until: DateTime<Utc>,
        ) -> Result<bool, DomainError> {
            if self.fail_acquire {
                return Err(DomainError::Database("acquire failed".to_string()));
            }
            let mut locks = self.locks.lock().unwrap();
            match locks.get(job_type) {
                Some((_, until)) if *until >= Utc::now() => Ok(false),
                _ => {
                    locks.insert(job_type.to_string(), (instance_id, lock_until));
                    Ok(true)
                }
            }
        }

        fn release(&self, job_type: &str, instance_id: Uuid) -> Result<(), DomainError> {
            let mut locks = self.locks.lock().unwrap();
            if locks
                .get(job_type)
                .is_some_and(|(owner, _)| *owner == instance_id)
            {
                locks.remove(job_type);
            }
            Ok(())
        }

        fn heartbeat(
            &self,
            id: Uuid,
            _job_type: &str,
            _instance_id: Uuid,
            at: DateTime<Utc>,
            _lock_until: DateTime<Utc>,
        ) -> Result<JobStatus, DomainError> {
            if self.fail_heartbeat {
                return Err(DomainError::Database("heartbeat failed".to_string()));
            }
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
                job.heartbeat_at = Some(at);
                Ok(job.status)
            } else {
                Err(DomainError::NotFound(id))
            }
        }

        fn set_finished(&self, id: Uuid, finished_at: DateTime<Utc>) -> Result<(), DomainError> {
            if self.fail_set_finished {
                return Err(DomainError::Database("set_finished failed".to_string()));
            }
            let mut jobs = self.jobs.lock().unwrap();
            let job = jobs
                .iter_mut()
                .find(|job| job.id == id)
                .ok_or(DomainError::NotFound(id))?;
            job.status = JobStatus::Finished;
            job.finished_at = Some(finished_at);
            Ok(())
        }

        fn set_failed(
            &self,
            id: Uuid,
            finished_at: DateTime<Utc>,
            message: &str,
        ) -> Result<(), DomainError> {
            if self.fail_set_failed {
                return Err(DomainError::Database("set_failed failed".to_string()));
            }
            let mut jobs = self.jobs.lock().unwrap();
            let job = jobs
                .iter_mut()
                .find(|job| job.id == id)
                .ok_or(DomainError::NotFound(id))?;
            job.status = JobStatus::Failed;
            job.finished_at = Some(finished_at);
            job.failure_message = Some(message.to_string());
            Ok(())
        }

        fn request_cancellation(&self, id: Uuid) -> Result<(), DomainError> {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(job) = jobs.iter_mut().find(|job| job.id == id)
                && job.status == JobStatus::Running
            {
                job.status = JobStatus::CancellationRequested;
            }
            Ok(())
        }

        fn mark_cancelled(&self, id: Uuid, finished_at: DateTime<Utc>) -> Result<(), DomainError> {
            if self.fail_mark_cancelled {
                return Err(DomainError::Database("mark_cancelled failed".to_string()));
            }
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(job) = jobs.iter_mut().find(|job| job.id == id)
                && matches!(
                    job.status,
                    JobStatus::Running | JobStatus::CancellationRequested
                )
            {
                job.status = JobStatus::Cancelled;
                job.finished_at = Some(finished_at);
                job.failure_message = Some("cancelled".to_string());
            }
            Ok(())
        }

        fn update_metadata(
            &self,
            id: Uuid,
            key: &str,
            value: serde_json::Value,
        ) -> Result<(), DomainError> {
            if self.fail_update_metadata_status
                && key.ends_with("_status")
                && matches!(value.as_str(), Some("FINISHED") | Some("FAILED"))
            {
                return Err(DomainError::Database("update metadata failed".to_string()));
            }
            let mut jobs = self.jobs.lock().unwrap();
            let job = jobs
                .iter_mut()
                .find(|job| job.id == id)
                .ok_or(DomainError::NotFound(id))?;
            job.metadata.insert(key.to_string(), value);
            Ok(())
        }

        fn find_by_id(&self, id: Uuid) -> Result<Option<Job>, DomainError> {
            Ok(self
                .jobs
                .lock()
                .unwrap()
                .iter()
                .find(|job| job.id == id)
                .cloned())
        }

        fn find_all(
            &self,
            _job_type: Option<&str>,
            _status: Option<JobStatus>,
        ) -> Result<Vec<Job>, DomainError> {
            Ok(self.jobs.lock().unwrap().clone())
        }

        fn find_active_by_type(&self, job_type: &str) -> Result<Vec<Job>, DomainError> {
            if self.fail_find_running {
                return Err(DomainError::Database("find running failed".to_string()));
            }
            Ok(self
                .jobs
                .lock()
                .unwrap()
                .iter()
                .filter(|job| {
                    job.job_type == job_type
                        && matches!(
                            job.status,
                            JobStatus::Running | JobStatus::CancellationRequested
                        )
                })
                .cloned()
                .collect())
        }

        fn find_last_finished_by_type(&self, job_type: &str) -> Result<Option<Job>, DomainError> {
            if self.fail_find_last_finished {
                return Err(DomainError::Database("find last failed".to_string()));
            }
            Ok(self
                .jobs
                .lock()
                .unwrap()
                .iter()
                .filter(|job| job.job_type == job_type && job.status == JobStatus::Finished)
                .max_by_key(|job| job.finished_at)
                .cloned())
        }

        fn reconcile_stale_active(
            &self,
            _job_type: &str,
            _heartbeat_before: DateTime<Utc>,
            _now: DateTime<Utc>,
        ) -> Result<(), DomainError> {
            Ok(())
        }
    }

    /// In-memory data-source repository; `fail_find` simulates DB errors.
    struct MockDataSourceRepository {
        data_sources: Mutex<Vec<DataSource>>,
        fail_find: bool,
        fail_update_imported_until: bool,
        fail_update_last_updated: bool,
        fail_update_measurement_bounds: bool,
    }

    impl MockDataSourceRepository {
        fn new(data_sources: Vec<DataSource>) -> Self {
            Self {
                data_sources: Mutex::new(data_sources),
                fail_find: false,
                fail_update_imported_until: false,
                fail_update_last_updated: false,
                fail_update_measurement_bounds: false,
            }
        }

        fn set_fail_find(&mut self, fail: bool) {
            self.fail_find = fail;
        }

        fn set_fail_update_imported_until(&mut self, fail: bool) {
            self.fail_update_imported_until = fail;
        }

        fn set_fail_update_last_updated(&mut self, fail: bool) {
            self.fail_update_last_updated = fail;
        }

        fn set_fail_update_measurement_bounds(&mut self, fail: bool) {
            self.fail_update_measurement_bounds = fail;
        }
    }

    impl DataSourceRepository for MockDataSourceRepository {
        fn upsert(&self, _data_source: DataSource) -> Result<(), DomainError> {
            Ok(())
        }

        fn find_by_id(&self, id: DataSourceId) -> Result<Option<DataSource>, DomainError> {
            if self.fail_find {
                return Err(DomainError::Database("find failed".to_string()));
            }
            Ok(self
                .data_sources
                .lock()
                .unwrap()
                .iter()
                .find(|ds| ds.id == id)
                .cloned())
        }

        fn find_all(&self) -> Result<Vec<DataSource>, DomainError> {
            Ok(self.data_sources.lock().unwrap().clone())
        }

        fn delete(&self, _id: DataSourceId) -> Result<(), DomainError> {
            Ok(())
        }

        fn update_imported_until(
            &self,
            id: DataSourceId,
            timestamp: DateTime<Utc>,
        ) -> Result<(), DomainError> {
            if self.fail_update_imported_until {
                return Err(DomainError::Database(
                    "update imported_until failed".to_string(),
                ));
            }
            if let Some(ds) = self
                .data_sources
                .lock()
                .unwrap()
                .iter_mut()
                .find(|ds| ds.id == id)
            {
                ds.imported_until = Some(timestamp);
            }
            Ok(())
        }

        fn clear_imported_until(&self, id: DataSourceId) -> Result<(), DomainError> {
            if let Some(ds) = self
                .data_sources
                .lock()
                .unwrap()
                .iter_mut()
                .find(|ds| ds.id == id)
            {
                ds.imported_until = None;
            }
            Ok(())
        }

        fn update_last_updated(
            &self,
            id: DataSourceId,
            timestamp: DateTime<Utc>,
        ) -> Result<(), DomainError> {
            if self.fail_update_last_updated {
                return Err(DomainError::Database(
                    "update last_updated failed".to_string(),
                ));
            }
            if let Some(ds) = self
                .data_sources
                .lock()
                .unwrap()
                .iter_mut()
                .find(|ds| ds.id == id)
            {
                ds.last_updated_at = Some(timestamp);
            }
            Ok(())
        }

        fn update_measurement_bounds(
            &self,
            id: DataSourceId,
            first: Option<DateTime<Utc>>,
            last: Option<DateTime<Utc>>,
        ) -> Result<(), DomainError> {
            if self.fail_update_measurement_bounds {
                return Err(DomainError::Database(
                    "update measurement bounds failed".to_string(),
                ));
            }
            if let Some(ds) = self
                .data_sources
                .lock()
                .unwrap()
                .iter_mut()
                .find(|ds| ds.id == id)
            {
                if let Some(first) = first {
                    ds.first_measurement_at = Some(
                        ds.first_measurement_at
                            .map_or(first, |existing| existing.min(first)),
                    );
                }
                if let Some(last) = last {
                    ds.last_measurement_at = Some(
                        ds.last_measurement_at
                            .map_or(last, |existing| existing.max(last)),
                    );
                }
            }
            Ok(())
        }
    }

    /// Records station/channel/measurement saves (never actually queried here).
    struct RecordingDataRepositories {
        stations: Mutex<Vec<CountingStation>>,
        channels: Mutex<Vec<Channel>>,
        measurements: Mutex<Vec<Measurement>>,
    }

    impl RecordingDataRepositories {
        fn new() -> Self {
            Self {
                stations: Mutex::new(Vec::new()),
                channels: Mutex::new(Vec::new()),
                measurements: Mutex::new(Vec::new()),
            }
        }
    }

    impl CountingStationRepository for RecordingDataRepositories {
        fn save(&self, station: CountingStation) -> Result<(), DomainError> {
            self.stations.lock().unwrap().push(station);
            Ok(())
        }

        fn update(&self, station: CountingStation) -> Result<(), DomainError> {
            let mut stations = self.stations.lock().unwrap();
            if let Some(existing) = stations.iter_mut().find(|s| s.id == station.id) {
                *existing = station;
            }
            Ok(())
        }

        fn find_by_id(&self, _id: station_vo::Id) -> Result<CountingStation, DomainError> {
            Err(DomainError::NotFound(Uuid::new_v4()))
        }

        fn find_all(&self) -> Result<Vec<CountingStation>, DomainError> {
            Ok(self.stations.lock().unwrap().clone())
        }

        fn find_by_external_datasource_id(
            &self,
            _external_id: station_vo::ExternalDatasourceId,
        ) -> Result<Option<CountingStation>, DomainError> {
            Ok(None)
        }

        fn find_filtered(&self, _name: Option<&str>) -> Result<Vec<CountingStation>, DomainError> {
            Ok(Vec::new())
        }
    }

    impl ChannelRepository for RecordingDataRepositories {
        fn save(&self, channel: Channel) -> Result<(), DomainError> {
            self.channels.lock().unwrap().push(channel);
            Ok(())
        }

        fn update(&self, channel: Channel) -> Result<(), DomainError> {
            let mut channels = self.channels.lock().unwrap();
            if let Some(existing) = channels.iter_mut().find(|c| c.id == channel.id) {
                *existing = channel;
            }
            Ok(())
        }

        fn find_by_id(&self, _id: channel_vo::Id) -> Result<Channel, DomainError> {
            Err(DomainError::NotFound(Uuid::new_v4()))
        }

        fn find_all(&self) -> Result<Vec<Channel>, DomainError> {
            Ok(self.channels.lock().unwrap().clone())
        }

        fn find_by_counting_station_id(
            &self,
            _station_id: channel_vo::CountingStationId,
        ) -> Result<Vec<Channel>, DomainError> {
            Ok(Vec::new())
        }

        fn find_by_external_datasource_id(
            &self,
            _external_id: channel_vo::ExternalDatasourceId,
        ) -> Result<Option<Channel>, DomainError> {
            Ok(None)
        }

        fn find_filtered(
            &self,
            _counting_station_id: Option<channel_vo::CountingStationId>,
            _name: Option<&str>,
        ) -> Result<Vec<Channel>, DomainError> {
            Ok(Vec::new())
        }
    }

    impl MeasurementRepository for RecordingDataRepositories {
        fn save(&self, measurement: Measurement) -> Result<(), DomainError> {
            self.measurements.lock().unwrap().push(measurement);
            Ok(())
        }

        fn save_batch(&self, measurements: Vec<Measurement>) -> Result<u64, DomainError> {
            let len = measurements.len() as u64;
            self.measurements.lock().unwrap().extend(measurements);
            Ok(len)
        }

        fn find_by_id(&self, _id: measurement_vo::Id) -> Result<Measurement, DomainError> {
            Err(DomainError::NotFound(Uuid::new_v4()))
        }

        fn find_by_channel_id(
            &self,
            _channel_id: measurement_vo::ChannelId,
        ) -> Result<Vec<Measurement>, DomainError> {
            Ok(Vec::new())
        }

        fn find_page(
            &self,
            _channel_id: Option<measurement_vo::ChannelId>,
            _offset: usize,
            _limit: usize,
        ) -> Result<Vec<Measurement>, DomainError> {
            Ok(Vec::new())
        }

        fn sum(
            &self,
            _from: chrono::DateTime<chrono::Utc>,
            _to: chrono::DateTime<chrono::Utc>,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<i64, DomainError> {
            Ok(0)
        }

        fn sum_buckets(
            &self,
            _from: chrono::DateTime<chrono::Utc>,
            _to: chrono::DateTime<chrono::Utc>,
            _granularity: crate::core::domain::measurements::repository_port::BucketGranularity,
            _origin: chrono::DateTime<chrono::Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<crate::core::domain::measurements::repository_port::TimeBucket>, DomainError>
        {
            Ok(Vec::new())
        }

        fn sum_buckets_by_channel(
            &self,
            _from: chrono::DateTime<chrono::Utc>,
            _to: chrono::DateTime<chrono::Utc>,
            _granularity: crate::core::domain::measurements::repository_port::BucketGranularity,
            _origin: chrono::DateTime<chrono::Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::ChannelBucket>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn sum_weekdays(
            &self,
            _from: chrono::DateTime<chrono::Utc>,
            _to: chrono::DateTime<chrono::Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::WeekdayTotal>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn sum_hours(
            &self,
            _from: chrono::DateTime<chrono::Utc>,
            _to: chrono::DateTime<chrono::Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<crate::core::domain::measurements::repository_port::HourTotal>, DomainError>
        {
            Ok(Vec::new())
        }

        fn sum_hours_by_channel(
            &self,
            _from: chrono::DateTime<chrono::Utc>,
            _to: chrono::DateTime<chrono::Utc>,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::ChannelHourTotal>,
            DomainError,
        > {
            Ok(Vec::new())
        }
        fn sum_by_channel(
            &self,
            _from: chrono::DateTime<chrono::Utc>,
            _to: chrono::DateTime<chrono::Utc>,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<
            Vec<crate::core::domain::measurements::repository_port::ChannelTotal>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn sum_by_month(
            &self,
            _timezone: &str,
            _channel_ids: &[measurement_vo::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<crate::core::domain::measurements::repository_port::MonthTotal>, DomainError>
        {
            Ok(Vec::new())
        }
    }

    /// A provider that serves fixed external-id records and source-level pages.
    struct ScriptedProvider {
        stations: Vec<CountingStationRecord>,
        channels: Vec<ChannelRecord>,
        batches: Mutex<VecDeque<SourceMeasurementBatch>>,
    }

    impl DataProvider for ScriptedProvider {
        fn check_health(&self) -> HealthStatus {
            HealthStatus::Up
        }

        fn get_all_counting_stations(&self) -> Result<Vec<CountingStationRecord>, ProviderError> {
            Ok(self.stations.clone())
        }

        fn get_all_channels(&self) -> Result<Vec<ChannelRecord>, ProviderError> {
            Ok(self.channels.clone())
        }

        fn get_measurements_source(
            &self,
            _from: Option<DateTime<Utc>>,
            _max_batch_size: usize,
        ) -> Result<SourceMeasurementBatch, ProviderError> {
            self.batches
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| ProviderError::InvalidData("no more pages".to_string()))
        }

        fn max_measurement_batch_size(&self) -> usize {
            100
        }
    }

    /// A provider whose station read always fails with a provider-level error
    /// (as an upstream that has fully migrated does).
    struct FailingProvider;

    impl DataProvider for FailingProvider {
        fn check_health(&self) -> HealthStatus {
            HealthStatus::Down("migrated".to_string())
        }

        fn get_all_counting_stations(&self) -> Result<Vec<CountingStationRecord>, ProviderError> {
            Err(ProviderError::Unreachable("no usable counter".to_string()))
        }

        fn get_all_channels(&self) -> Result<Vec<ChannelRecord>, ProviderError> {
            Ok(Vec::new())
        }

        fn get_measurements_source(
            &self,
            _from: Option<DateTime<Utc>>,
            _max_batch_size: usize,
        ) -> Result<SourceMeasurementBatch, ProviderError> {
            Ok(SourceMeasurementBatch {
                measurements: vec![],
                next_from: None,
                more: false,
            })
        }

        fn max_measurement_batch_size(&self) -> usize {
            100
        }
    }

    fn runtime(provider: Arc<dyn DataProvider>) -> DataSourceRuntime {
        DataSourceRuntime {
            data_source_id: DataSourceId(DataSource::id_from_name("Münster")),
            provider,
        }
    }

    fn running_job(job_type: &str, started: DateTime<Utc>) -> Job {
        Job::running(
            Uuid::new_v4(),
            DATA_SOURCE_UPDATE_JOB_NAME.to_string(),
            job_type.to_string(),
            INSTANCE,
            started,
        )
    }

    fn finished_job(job_type: &str) -> Job {
        let now = Utc::now();
        let mut job = Job::running(
            Uuid::new_v4(),
            DATA_SOURCE_UPDATE_JOB_NAME.to_string(),
            job_type.to_string(),
            INSTANCE,
            now - Duration::seconds(60),
        );
        job.status = JobStatus::Finished;
        job.finished_at = Some(now);
        job
    }

    /// A FINISHED job whose `finished_at` is the given instant, so tests can
    /// control whether the last successful run is overdue.
    fn finished_job_at(job_type: &str, finished_at: DateTime<Utc>) -> Job {
        let mut job = Job::running(
            Uuid::new_v4(),
            DATA_SOURCE_UPDATE_JOB_NAME.to_string(),
            job_type.to_string(),
            INSTANCE,
            finished_at - Duration::seconds(60),
        );
        job.status = JobStatus::Finished;
        job.finished_at = Some(finished_at);
        job
    }

    /// An in-memory import-run repository recording the runs written by the
    /// service under test (the run bookkeeping must not disturb the job-level
    /// assertions the other tests make).
    #[derive(Default)]
    struct MemoryImportRunRepository {
        runs: Mutex<Vec<DataImportRun>>,
        fail_insert: Mutex<bool>,
        fail_finish: Mutex<bool>,
        fail_fail: Mutex<bool>,
        fail_progress: Mutex<bool>,
        /// Facts recorded by `finish_with_facts` (one entry per finalized run).
        finished_facts: Mutex<Vec<ImportRunFacts>>,
        /// Facts recorded by `fail_with_facts` (one entry per failed run).
        failed_facts: Mutex<Vec<ImportRunFacts>>,
        /// Facts recorded by `update_progress` (one entry per live write).
        progress_facts: Mutex<Vec<ImportRunFacts>>,
    }

    impl MemoryImportRunRepository {
        fn set_fail_insert(&self, fail: bool) {
            *self.fail_insert.lock().unwrap() = fail;
        }

        fn set_fail_finish(&self, fail: bool) {
            *self.fail_finish.lock().unwrap() = fail;
        }

        fn set_fail_fail(&self, fail: bool) {
            *self.fail_fail.lock().unwrap() = fail;
        }

        fn set_fail_progress(&self, fail: bool) {
            *self.fail_progress.lock().unwrap() = fail;
        }

        /// Applies a terminal transition to the stored run, like the Postgres
        /// adapter would, so tests can assert the persisted end state.
        fn transition(
            &self,
            id: Uuid,
            status: ImportRunStatus,
            finished_at: DateTime<Utc>,
            failure_message: Option<String>,
        ) {
            if let Some(run) = self
                .runs
                .lock()
                .unwrap()
                .iter_mut()
                .find(|run| run.id == id)
            {
                run.status = status;
                run.finished_at = Some(finished_at);
                run.failure_message = failure_message;
            }
        }
    }

    impl DataImportRunRepository for MemoryImportRunRepository {
        fn insert(&self, run: &DataImportRun) -> Result<(), DomainError> {
            if *self.fail_insert.lock().unwrap() {
                return Err(DomainError::Database("insert run failed".to_string()));
            }
            self.runs.lock().unwrap().push(run.clone());
            Ok(())
        }

        fn update_progress(&self, _id: Uuid, facts: ImportRunFacts) -> Result<(), DomainError> {
            if *self.fail_progress.lock().unwrap() {
                return Err(DomainError::Database("update progress failed".to_string()));
            }
            self.progress_facts.lock().unwrap().push(facts);
            Ok(())
        }

        fn finish(&self, id: Uuid, finished_at: DateTime<Utc>) -> Result<(), DomainError> {
            if *self.fail_finish.lock().unwrap() {
                return Err(DomainError::Database("finish run failed".to_string()));
            }
            self.transition(id, ImportRunStatus::Finished, finished_at, None);
            Ok(())
        }

        fn fail(
            &self,
            id: Uuid,
            finished_at: DateTime<Utc>,
            message: &str,
        ) -> Result<(), DomainError> {
            if *self.fail_fail.lock().unwrap() {
                return Err(DomainError::Database("fail run failed".to_string()));
            }
            self.transition(
                id,
                ImportRunStatus::Failed,
                finished_at,
                Some(message.to_string()),
            );
            Ok(())
        }

        fn finish_with_facts(
            &self,
            id: Uuid,
            finished_at: DateTime<Utc>,
            facts: ImportRunFacts,
        ) -> Result<(), DomainError> {
            self.finished_facts.lock().unwrap().push(facts);
            self.finish(id, finished_at)
        }

        fn fail_with_facts(
            &self,
            id: Uuid,
            finished_at: DateTime<Utc>,
            message: &str,
            facts: ImportRunFacts,
        ) -> Result<(), DomainError> {
            self.failed_facts.lock().unwrap().push(facts);
            self.fail(id, finished_at, message)
        }

        fn latest_by_data_source(
            &self,
            data_source_id: DataSourceId,
        ) -> Result<Option<DataImportRun>, DomainError> {
            Ok(self
                .runs
                .lock()
                .unwrap()
                .iter()
                .filter(|run| run.data_source_id == data_source_id)
                .max_by_key(|run| run.started_at)
                .cloned())
        }

        fn finalize_orphaned_running(
            &self,
            _older_than: DateTime<Utc>,
        ) -> Result<u64, DomainError> {
            // The update-service test double owns its runs only while its own
            // worker is active; the reaper is exercised by the reconciliation
            // service tests instead.
            Ok(0)
        }
    }

    /// A provider-message store that returns fixed warning/error counts so the
    /// update service's per-run facts snapshot can be asserted.
    struct RecordingProviderMessageStore {
        warnings: i64,
        errors: i64,
    }

    impl ProviderMessageStore for RecordingProviderMessageStore {
        fn record(
            &self,
            _data_source_id: DataSourceId,
            _severity: ProviderMessageSeverity,
            _message: &str,
        ) -> Result<(), DomainError> {
            Ok(())
        }

        fn find_by_data_source(
            &self,
            _data_source_id: DataSourceId,
        ) -> Result<
            Vec<crate::core::domain::data_source::provider_message::ProviderMessage>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn count_since(
            &self,
            _data_source_id: DataSourceId,
            severity: ProviderMessageSeverity,
            _since: DateTime<Utc>,
        ) -> Result<i64, DomainError> {
            Ok(match severity {
                ProviderMessageSeverity::Warning => self.warnings,
                ProviderMessageSeverity::Error => self.errors,
                _ => 0,
            })
        }
    }

    /// A provider-message store whose counters fail, exercising the best-effort
    /// live-progress path.
    struct FailingProviderMessageStore;

    impl ProviderMessageStore for FailingProviderMessageStore {
        fn record(
            &self,
            _data_source_id: DataSourceId,
            _severity: ProviderMessageSeverity,
            _message: &str,
        ) -> Result<(), DomainError> {
            Ok(())
        }

        fn find_by_data_source(
            &self,
            _data_source_id: DataSourceId,
        ) -> Result<
            Vec<crate::core::domain::data_source::provider_message::ProviderMessage>,
            DomainError,
        > {
            Ok(Vec::new())
        }

        fn count_since(
            &self,
            _data_source_id: DataSourceId,
            _severity: ProviderMessageSeverity,
            _since: DateTime<Utc>,
        ) -> Result<i64, DomainError> {
            Err(DomainError::Database("count failed".to_string()))
        }
    }

    /// A service wired to the given (fault-injectable) import-run repository.
    fn service_with_import_runs(
        job_repo: Arc<MockJobRepository>,
        data_source_repo: Arc<MockDataSourceRepository>,
        import_runs: Arc<MemoryImportRunRepository>,
        runtimes: Vec<DataSourceRuntime>,
    ) -> DataSourceUpdateService {
        service_with_import_runs_and_configuration(
            job_repo,
            data_source_repo,
            import_runs,
            Arc::new(configuration()),
            runtimes,
        )
    }

    /// A service wired to explicit import-run repository and configuration
    /// doubles (so a test can inject a specific cron schedule).
    fn service_with_import_runs_and_configuration(
        job_repo: Arc<MockJobRepository>,
        data_source_repo: Arc<MockDataSourceRepository>,
        import_runs: Arc<MemoryImportRunRepository>,
        configuration: Arc<Configuration>,
        runtimes: Vec<DataSourceRuntime>,
    ) -> DataSourceUpdateService {
        let data_repos = Arc::new(RecordingDataRepositories::new());
        let station_repo: Arc<dyn CountingStationRepository + Send + Sync> = data_repos.clone();
        let channel_repo: Arc<dyn ChannelRepository + Send + Sync> = data_repos.clone();
        let measurement_repo: Arc<dyn MeasurementRepository + Send + Sync> = data_repos.clone();
        let data_import = Arc::new(DataImportService::new(
            station_repo,
            channel_repo,
            measurement_repo,
        ));
        DataSourceUpdateService::new(
            job_repo,
            data_source_repo,
            import_runs,
            data_import,
            configuration,
            runtimes,
            INSTANCE,
        )
    }

    /// A service with a default (never-failing) import-run repository.
    fn service_with(
        job_repo: Arc<MockJobRepository>,
        data_source_repo: Arc<MockDataSourceRepository>,
        runtimes: Vec<DataSourceRuntime>,
    ) -> DataSourceUpdateService {
        service_with_import_runs(
            job_repo,
            data_source_repo,
            Arc::new(MemoryImportRunRepository::default()),
            runtimes,
        )
    }

    fn data_source() -> DataSource {
        DataSource::new("Münster".to_string(), "provider".to_string())
    }

    #[test]
    fn runs_when_job_has_never_succeeded() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].job_type, DATA_SOURCE_UPDATE_JOB_TYPE);
        assert_eq!(jobs[0].status, JobStatus::Finished);
        assert_eq!(jobs[0].instance_id, Some(INSTANCE));
    }

    #[test]
    fn skips_when_another_run_is_still_within_lifetime() {
        let now = Utc::now();
        let running = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, now);
        let job_repo = Arc::new(MockJobRepository::new(vec![running]));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        // No new job was created (the RUNNING job still blocks).
        assert_eq!(job_repo.jobs().len(), 1);
        assert_eq!(job_repo.jobs()[0].status, JobStatus::Running);
    }

    #[test]
    fn skips_when_job_already_succeeded_and_not_overdue() {
        let job_repo = Arc::new(MockJobRepository::new(vec![finished_job(
            DATA_SOURCE_UPDATE_JOB_TYPE,
        )]));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        assert_eq!(
            job_repo.jobs().len(),
            1,
            "no new job after a recent success"
        );
    }

    #[test]
    fn runs_when_last_run_is_overdue() {
        // The last successful run finished ~2 days ago: with the daily cron at
        // 03:00 at least one trigger has been missed, so the job must run now.
        let finished = Utc::now() - Duration::days(2);
        let job_repo = Arc::new(MockJobRepository::new(vec![finished_job_at(
            DATA_SOURCE_UPDATE_JOB_TYPE,
            finished,
        )]));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 2, "seeded finished job + a new overdue run");
        assert_eq!(jobs[0].status, JobStatus::Finished);
        assert_eq!(jobs[1].status, JobStatus::Finished);
    }

    #[test]
    fn starts_an_overdue_update_with_the_reported_hourly_cron() {
        // Mirrors the reported configuration: an hourly cron ("0 0 * * * *")
        // with a last successful run ~12 days ago must be started at the next
        // `run_if_due` (e.g. scheduler startup).
        let finished = Utc::now() - Duration::days(12);
        let job_repo = Arc::new(MockJobRepository::new(vec![finished_job_at(
            DATA_SOURCE_UPDATE_JOB_TYPE,
            finished,
        )]));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with_import_runs_and_configuration(
            job_repo.clone(),
            data_source_repo,
            Arc::new(MemoryImportRunRepository::default()),
            Arc::new(configuration_with_cron("0 0 * * * *")),
            Vec::new(),
        );

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(
            jobs.len(),
            2,
            "an overdue run with an hourly cron must start a new job"
        );
        assert_eq!(jobs[1].status, JobStatus::Finished);
    }

    #[test]
    fn runs_on_cron_tick() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Finished);
    }

    #[test]
    fn skips_when_another_instance_holds_the_lock() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        // Another instance already owns the type's lock.
        job_repo
            .acquire(
                DATA_SOURCE_UPDATE_JOB_TYPE,
                Uuid::new_v4(),
                Utc::now() + Duration::hours(1),
            )
            .unwrap();
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        assert!(
            job_repo.jobs().is_empty(),
            "a foreign lock prevents claiming a new job"
        );
    }

    #[test]
    fn skips_when_acquire_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_acquire(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        // The acquire error is logged and no job is recorded.
        assert!(job_repo.jobs().is_empty());
    }

    #[test]
    fn records_cancelled_when_a_cancellation_request_arrives() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        // Seed a RUNNING aggregate job whose cancellation has been requested.
        let job = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, Utc::now());
        job_repo.insert(job.clone()).unwrap();
        job_repo.request_cancellation(job.id).unwrap();

        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        // The import loop honors the request at the next batch boundary; the
        // source's run is recorded as FAILED ("cancelled") so it stays out of
        // the average...
        let outcome = service.run_updates(job.id);
        assert!(outcome.is_ok());

        // ...and the aggregate job is finalized as CANCELLED.
        service.finalize(job.id, &job.name, outcome);
        let stored = job_repo.find_by_id(job.id).unwrap().unwrap();
        assert_eq!(stored.status, JobStatus::Cancelled);
    }

    #[test]
    fn cancelled_import_ends_the_run_failed_with_a_message() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        // Seed a RUNNING aggregate job whose cancellation has been requested.
        let job = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, Utc::now());
        job_repo.insert(job.clone()).unwrap();
        job_repo.request_cancellation(job.id).unwrap();

        let service = service_with_import_runs(
            job_repo.clone(),
            data_source_repo,
            import_runs.clone(),
            vec![measured_runtime(t0)],
        );

        let outcome = service.run_updates(job.id);
        assert!(outcome.is_ok(), "a cooperative stop is a partial success");

        // The run is NOT finished: a cancelled import must stay out of the
        // successful-only average duration. It ends FAILED with the explicit
        // message "cancelled".
        let runs = import_runs.runs.lock().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(
            runs[0].status,
            ImportRunStatus::Failed,
            "a cancelled import must not be recorded as FINISHED"
        );
        assert_eq!(runs[0].failure_message.as_deref(), Some("cancelled"));
        assert!(
            runs[0].finished_at.is_some(),
            "a cancelled run still carries its end timestamp"
        );
    }

    #[test]
    fn provider_failure_does_not_fail_the_aggregate_job() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let provider: Arc<dyn DataProvider> = Arc::new(FailingProvider);
        let service = service_with(job_repo.clone(), data_source_repo, vec![runtime(provider)]);

        service.run_if_due();

        // A provider-level source failure is logged but must not fail the whole
        // update job; the source's own status is recorded FAILED so it stays
        // visible on the data-source detail page.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(
            jobs[0].status,
            JobStatus::Finished,
            "a single provider failure must not fail the aggregate job"
        );
        let source_id = DataSourceId(DataSource::id_from_name("Münster"));
        assert_eq!(
            jobs[0].metadata.get(&status_key(source_id)),
            Some(&serde_json::json!("FAILED")),
            "the failing source records its per-source FAILED status"
        );
    }

    #[test]
    fn marks_job_failed_when_update_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let mut data_source_repo = MockDataSourceRepository::new(vec![data_source()]);
        data_source_repo.set_fail_find(true);
        let data_source_repo = Arc::new(data_source_repo);
        let provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: Vec::new(),
            channels: Vec::new(),
            batches: Mutex::new(VecDeque::new()),
        });
        let service = service_with(job_repo.clone(), data_source_repo, vec![runtime(provider)]);

        service.run_if_due();

        // RUNNING -> FAILED.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Failed);
        assert!(jobs[0].failure_message.is_some());
    }

    #[test]
    fn records_progress_and_advances_imported_until() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: vec![station_record("station-1")],
            channels: vec![channel_record("channel-1", "station-1")],
            batches: Mutex::new(VecDeque::from([SourceMeasurementBatch {
                measurements: vec![SourceMeasurement {
                    channel_external_id: "channel-1".to_string(),
                    record: measurement_record(1, t0),
                }],
                next_from: Some(t0),
                more: false,
            }])),
        });

        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let service = service_with(
            job_repo.clone(),
            data_source_repo.clone(),
            vec![runtime(provider)],
        );

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Finished);
        let source_id = DataSourceId(DataSource::id_from_name("Münster"));
        assert_eq!(
            jobs[0].metadata.get(&processed_measurements_key(source_id)),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            jobs[0].metadata.get(&added_measurements_key(source_id)),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            jobs[0].metadata.get(&status_key(source_id)),
            Some(&serde_json::json!("FINISHED")),
            "a finished source records its per-source FINISHED status"
        );

        let stored = data_source_repo
            .find_by_id(DataSourceId(DataSource::id_from_name("Münster")))
            .unwrap()
            .unwrap();
        assert_eq!(stored.imported_until, Some(t0));
        assert!(
            stored.last_updated_at.is_some(),
            "a successful source update stamps last_updated_at (drives the header)"
        );
    }

    #[test]
    fn records_import_run_facts_including_provider_message_counts() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: vec![station_record("station-1")],
            channels: vec![channel_record("channel-1", "station-1")],
            batches: Mutex::new(VecDeque::from([SourceMeasurementBatch {
                measurements: vec![SourceMeasurement {
                    channel_external_id: "channel-1".to_string(),
                    record: measurement_record(1, t0),
                }],
                next_from: Some(t0),
                more: false,
            }])),
        });

        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        let service = service_with_import_runs(
            job_repo.clone(),
            data_source_repo,
            import_runs.clone(),
            vec![runtime(provider)],
        )
        .with_provider_message_store(Arc::new(RecordingProviderMessageStore {
            warnings: 2,
            errors: 1,
        }));

        service.run_if_due();

        assert_eq!(job_repo.jobs()[0].status, JobStatus::Finished);
        let facts = import_runs.finished_facts.lock().unwrap().clone();
        assert_eq!(facts.len(), 1, "the successful run records its facts");
        assert_eq!(facts[0].added_measurements, 1);
        assert_eq!(facts[0].added_stations, 1);
        assert_eq!(
            facts[0].warning_count, 2,
            "warning count is snapshotted from the provider-message store"
        );
        assert_eq!(facts[0].error_count, 1);
    }

    #[test]
    fn records_live_import_progress_before_the_run_finishes() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: vec![station_record("station-1")],
            channels: vec![channel_record("channel-1", "station-1")],
            batches: Mutex::new(VecDeque::from([SourceMeasurementBatch {
                measurements: vec![SourceMeasurement {
                    channel_external_id: "channel-1".to_string(),
                    record: measurement_record(1, t0),
                }],
                next_from: Some(t0),
                more: false,
            }])),
        });

        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        let service = service_with_import_runs(
            job_repo.clone(),
            data_source_repo,
            import_runs.clone(),
            vec![runtime(provider)],
        )
        .with_provider_message_store(Arc::new(RecordingProviderMessageStore {
            warnings: 2,
            errors: 1,
        }));

        service.run_if_due();

        let progress = import_runs.progress_facts.lock().unwrap().clone();
        assert_eq!(
            progress.len(),
            1,
            "the station sync writes one live progress snapshot"
        );
        assert_eq!(progress[0].added_stations, 1);
        assert_eq!(progress[0].added_measurements, 0);
        assert_eq!(progress[0].warning_count, 2);
        assert_eq!(progress[0].error_count, 1);

        let final_facts = import_runs.finished_facts.lock().unwrap().clone();
        assert_eq!(final_facts[0].added_measurements, 1);
        assert_eq!(
            final_facts[0].added_stations, progress[0].added_stations,
            "the final snapshot replaces the live counters"
        );
    }

    #[test]
    fn live_progress_write_failure_is_non_fatal() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        import_runs.set_fail_progress(true);
        let service =
            service_with_import_runs(job_repo, data_source_repo, import_runs.clone(), Vec::new())
                .with_provider_message_store(Arc::new(RecordingProviderMessageStore {
                    warnings: 0,
                    errors: 0,
                }));

        let mut last_progress_at = None;
        service.record_live_progress(
            Uuid::new_v4(),
            DataSourceId(DataSource::id_from_name("Münster")),
            Utc::now(),
            DataSourceImportProgress {
                added_measurements: 1,
                added_stations: 1,
            },
            &mut last_progress_at,
        );

        assert!(last_progress_at.is_some());
        assert!(
            import_runs.progress_facts.lock().unwrap().is_empty(),
            "a failed progress write is logged, not persisted"
        );
    }

    #[test]
    fn live_progress_skips_when_provider_message_counts_fail() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        let service =
            service_with_import_runs(job_repo, data_source_repo, import_runs.clone(), Vec::new())
                .with_provider_message_store(Arc::new(FailingProviderMessageStore));

        let mut last_progress_at = None;
        service.record_live_progress(
            Uuid::new_v4(),
            DataSourceId(DataSource::id_from_name("Münster")),
            Utc::now(),
            DataSourceImportProgress {
                added_measurements: 1,
                added_stations: 1,
            },
            &mut last_progress_at,
        );

        assert!(last_progress_at.is_some());
        assert!(
            import_runs.progress_facts.lock().unwrap().is_empty(),
            "a failed count skips the progress write"
        );
    }

    #[test]
    fn live_progress_is_throttled_between_writes() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        let service =
            service_with_import_runs(job_repo, data_source_repo, import_runs.clone(), Vec::new());

        let mut last_progress_at = Some(std::time::Instant::now());
        service.record_live_progress(
            Uuid::new_v4(),
            DataSourceId(DataSource::id_from_name("Münster")),
            Utc::now(),
            DataSourceImportProgress {
                added_measurements: 1,
                added_stations: 1,
            },
            &mut last_progress_at,
        );

        assert!(
            import_runs.progress_facts.lock().unwrap().is_empty(),
            "a progress report inside the throttle window is skipped"
        );
    }

    #[test]
    fn run_updates_persists_measurement_bounds() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let t1 = DateTime::parse_from_rfc3339("2024-06-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: vec![station_record("station-1")],
            channels: vec![channel_record("channel-1", "station-1")],
            batches: Mutex::new(VecDeque::from([SourceMeasurementBatch {
                measurements: vec![
                    SourceMeasurement {
                        channel_external_id: "channel-1".to_string(),
                        record: measurement_record(1, t0),
                    },
                    SourceMeasurement {
                        channel_external_id: "channel-1".to_string(),
                        record: measurement_record(1, t1),
                    },
                ],
                next_from: Some(t1),
                more: false,
            }])),
        });

        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let service = service_with(
            job_repo.clone(),
            data_source_repo.clone(),
            vec![runtime(provider)],
        );

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Finished);

        let stored = data_source_repo
            .find_by_id(DataSourceId(DataSource::id_from_name("Münster")))
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.first_measurement_at,
            Some(t0),
            "the run's earliest measurement is persisted as the lower bound"
        );
        assert_eq!(
            stored.last_measurement_at,
            Some(t1),
            "the run's latest measurement is persisted as the upper bound"
        );
    }

    #[test]
    fn run_updates_propagates_when_measurement_bounds_update_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let mut data_source_repo = MockDataSourceRepository::new(vec![data_source()]);
        data_source_repo.set_fail_update_measurement_bounds(true);
        let data_source_repo = Arc::new(data_source_repo);
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Failed);
        assert!(jobs[0].failure_message.is_some());
    }

    /// A runtime whose provider serves one measurement for channel-1 at `t0`
    /// with a real watermark, so `run_updates` tries to checkpoint it.
    fn measured_runtime(t0: DateTime<Utc>) -> DataSourceRuntime {
        let provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: vec![station_record("station-1")],
            channels: vec![channel_record("channel-1", "station-1")],
            batches: Mutex::new(VecDeque::from([SourceMeasurementBatch {
                measurements: vec![SourceMeasurement {
                    channel_external_id: "channel-1".to_string(),
                    record: measurement_record(1, t0),
                }],
                next_from: Some(t0),
                more: false,
            }])),
        });
        runtime(provider)
    }

    #[test]
    fn run_if_due_logs_and_returns_when_running_check_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_find_running(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        // The running-check error is logged and no run starts.
        assert!(job_repo.jobs().is_empty());
    }

    #[test]
    fn run_if_due_logs_when_last_finished_check_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_find_last_finished(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        // The last-finished error is logged and no run starts.
        assert!(job_repo.jobs().is_empty());
    }

    #[test]
    fn execute_logs_when_job_insert_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_insert(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        // The insert failure is logged; no job was recorded.
        assert!(job_repo.jobs().is_empty());
    }

    #[test]
    fn execute_logs_when_finish_marking_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_set_finished(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        // run_updates succeeds but the FINISHED marking fails: the job stays RUNNING.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Running);
    }

    #[test]
    fn execute_logs_when_failed_marking_fails_after_update_failure() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_set_failed(true);
        let job_repo = Arc::new(job_repo);
        let mut data_source_repo = MockDataSourceRepository::new(vec![data_source()]);
        data_source_repo.set_fail_find(true);
        let data_source_repo = Arc::new(data_source_repo);
        let provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: Vec::new(),
            channels: Vec::new(),
            batches: Mutex::new(VecDeque::new()),
        });
        let service = service_with(job_repo.clone(), data_source_repo, vec![runtime(provider)]);

        service.run_if_due();

        // The update failed and the FAILED marking itself failed: the job stays
        // RUNNING (the error was only logged).
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Running);
    }

    #[test]
    fn run_updates_logs_when_import_run_insert_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        import_runs.set_fail_insert(true);
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with_import_runs(
            job_repo.clone(),
            data_source_repo,
            import_runs,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        // The run-record insert failure is non-fatal: the source still updates.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Finished);
    }

    #[test]
    fn run_updates_propagates_when_watermark_checkpoint_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let mut data_source_repo = MockDataSourceRepository::new(vec![data_source()]);
        data_source_repo.set_fail_update_imported_until(true);
        let data_source_repo = Arc::new(data_source_repo);
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        // The per-batch checkpoint error aborts the source update -> RUNNING -> FAILED.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Failed);
        assert!(jobs[0].failure_message.is_some());
    }

    #[test]
    fn run_updates_propagates_when_last_updated_checkpoint_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let mut data_source_repo = MockDataSourceRepository::new(vec![data_source()]);
        data_source_repo.set_fail_update_last_updated(true);
        let data_source_repo = Arc::new(data_source_repo);
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Failed);
    }

    #[test]
    fn run_updates_logs_when_import_run_finish_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        import_runs.set_fail_finish(true);
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with_import_runs(
            job_repo.clone(),
            data_source_repo,
            import_runs,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        // The finish-failure is non-fatal (only logged).
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Finished);
    }

    #[test]
    fn run_updates_logs_when_run_failure_marking_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let mut data_source_repo = MockDataSourceRepository::new(vec![data_source()]);
        data_source_repo.set_fail_update_imported_until(true);
        let data_source_repo = Arc::new(data_source_repo);
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        import_runs.set_fail_fail(true);
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with_import_runs(
            job_repo.clone(),
            data_source_repo,
            import_runs,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        // The update failed and even recording the run failure failed: the job
        // is still marked FAILED (the bookkeeping error is only logged).
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Failed);
    }

    /// Builds a runtime for a data source with the given name (the shared
    /// `runtime` helper is hard-wired to Münster).
    fn named_runtime(name: &str, provider: Arc<dyn DataProvider>) -> DataSourceRuntime {
        DataSourceRuntime {
            data_source_id: DataSourceId(DataSource::id_from_name(name)),
            provider,
        }
    }

    /// A provider whose measurement read bumps a shared "active" counter while
    /// sleeping, so a test can observe that two sources really overlap.
    struct ConcurrencyProvider {
        active: Arc<Mutex<usize>>,
        max_active: Arc<Mutex<usize>>,
    }

    impl DataProvider for ConcurrencyProvider {
        fn check_health(&self) -> HealthStatus {
            HealthStatus::Up
        }

        fn get_all_counting_stations(&self) -> Result<Vec<CountingStationRecord>, ProviderError> {
            Ok(Vec::new())
        }

        fn get_all_channels(&self) -> Result<Vec<ChannelRecord>, ProviderError> {
            Ok(Vec::new())
        }

        fn get_measurements_source(
            &self,
            _from: Option<DateTime<Utc>>,
            _max_batch_size: usize,
        ) -> Result<SourceMeasurementBatch, ProviderError> {
            {
                let mut active = self.active.lock().unwrap();
                *active += 1;
                let mut max_active = self.max_active.lock().unwrap();
                if *active > *max_active {
                    *max_active = *active;
                }
            }
            // Keep every worker inside the measurement read long enough that a
            // sequential implementation would never see them overlap.
            std::thread::sleep(std::time::Duration::from_millis(100));
            {
                let mut active = self.active.lock().unwrap();
                *active -= 1;
            }
            Ok(SourceMeasurementBatch {
                measurements: Vec::new(),
                next_from: None,
                more: false,
            })
        }

        fn max_measurement_batch_size(&self) -> usize {
            100
        }
    }

    #[test]
    fn runs_all_data_sources_in_parallel() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let active = Arc::new(Mutex::new(0usize));
        let max_active = Arc::new(Mutex::new(0usize));
        let make = || ConcurrencyProvider {
            active: active.clone(),
            max_active: max_active.clone(),
        };
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![
                named_runtime("Münster", Arc::new(make())),
                named_runtime("Bonn", Arc::new(make())),
            ],
        );

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1, "one aggregate job covers all sources");
        assert_eq!(jobs[0].status, JobStatus::Finished);
        assert_eq!(
            *max_active.lock().unwrap(),
            2,
            "both data sources must be importing at the same time"
        );
        let muenster = DataSourceId(DataSource::id_from_name("Münster"));
        let bonn = DataSourceId(DataSource::id_from_name("Bonn"));
        assert_eq!(
            jobs[0].metadata.get(&status_key(muenster)),
            Some(&serde_json::json!("FINISHED"))
        );
        assert_eq!(
            jobs[0].metadata.get(&status_key(bonn)),
            Some(&serde_json::json!("FINISHED"))
        );
    }

    #[test]
    fn failing_source_records_failed_status_while_others_finish() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        // Münster finishes with one empty batch; Bonn's provider errors (empty
        // batch queue -> "no more pages") so only that source fails.
        let ok_provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: vec![station_record("station-1")],
            channels: vec![channel_record("channel-1", "station-1")],
            batches: Mutex::new(VecDeque::from([SourceMeasurementBatch {
                measurements: Vec::new(),
                next_from: None,
                more: false,
            }])),
        });
        let failing_provider: Arc<dyn DataProvider> = Arc::new(ScriptedProvider {
            stations: vec![station_record("station-2")],
            channels: vec![channel_record("channel-2", "station-2")],
            batches: Mutex::new(VecDeque::new()),
        });
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![
                named_runtime("Münster", ok_provider),
                named_runtime("Bonn", failing_provider),
            ],
        );

        service.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(
            jobs[0].status,
            JobStatus::Finished,
            "a per-source provider failure must not fail the aggregate job"
        );
        assert!(
            jobs[0].failure_message.is_none(),
            "a finished aggregate job carries no failure message"
        );
        let muenster = DataSourceId(DataSource::id_from_name("Münster"));
        let bonn = DataSourceId(DataSource::id_from_name("Bonn"));
        assert_eq!(
            jobs[0].metadata.get(&status_key(muenster)),
            Some(&serde_json::json!("FINISHED")),
            "the successful source finishes"
        );
        assert_eq!(
            jobs[0].metadata.get(&status_key(bonn)),
            Some(&serde_json::json!("FAILED")),
            "the failing source records its own FAILED status"
        );
    }

    #[test]
    fn port_trait_wrappers_delegate_to_run_if_due() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        // The scheduler drives the service through the scheduling port; the
        // wrapper must delegate to the inherent `run_if_due`.
        let scheduled: &dyn ScheduledJobPort = &service;
        scheduled.run_if_due();

        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1, "the first tick starts exactly one job");
        assert_eq!(jobs[0].status, JobStatus::Finished);
    }

    #[test]
    fn runs_when_finished_job_has_no_timestamps() {
        // A FINISHED job without timestamps is treated as overdue (defensive).
        let mut job = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, Utc::now());
        job.status = JobStatus::Finished;
        job.finished_at = None;
        job.started_at = None;
        let job_repo = Arc::new(MockJobRepository::new(vec![job]));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.run_if_due();

        assert_eq!(job_repo.jobs().len(), 2, "an untimed success is overdue");
    }

    #[test]
    fn run_updates_propagates_when_heartbeat_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_heartbeat(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        // The heartbeat error aborts the source update -> RUNNING -> FAILED.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Failed);
    }

    /// A provider that panics as soon as it is asked for its stations, so the
    /// service's worker thread panics and the join-error branch is exercised.
    struct PanickingProvider;

    impl DataProvider for PanickingProvider {
        fn check_health(&self) -> HealthStatus {
            HealthStatus::Up
        }

        fn get_all_counting_stations(&self) -> Result<Vec<CountingStationRecord>, ProviderError> {
            panic!("provider worker panic");
        }

        fn get_all_channels(&self) -> Result<Vec<ChannelRecord>, ProviderError> {
            Ok(Vec::new())
        }

        fn get_measurements_source(
            &self,
            _from: Option<DateTime<Utc>>,
            _max_batch_size: usize,
        ) -> Result<SourceMeasurementBatch, ProviderError> {
            Ok(SourceMeasurementBatch {
                measurements: vec![],
                next_from: None,
                more: false,
            })
        }

        fn max_measurement_batch_size(&self) -> usize {
            100
        }
    }

    #[test]
    fn run_updates_reports_a_panicking_source_as_provider_failure() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let provider: Arc<dyn DataProvider> = Arc::new(PanickingProvider);
        let service = service_with(job_repo.clone(), data_source_repo, vec![runtime(provider)]);

        service.run_if_due();

        // The panic is caught at the thread join as a provider failure, so the
        // aggregate job still finishes.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Finished);
    }

    #[test]
    fn finalize_logs_when_mark_cancelled_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_mark_cancelled(true);
        let job_repo = Arc::new(job_repo);
        let job = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, Utc::now());
        job_repo.insert(job.clone()).unwrap();
        job_repo.request_cancellation(job.id).unwrap();
        let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
        let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

        service.finalize(job.id, &job.name, Ok(()));

        // The finalize error is only logged; the job keeps its requested state.
        let stored = job_repo.find_by_id(job.id).unwrap().unwrap();
        assert_eq!(stored.status, JobStatus::CancellationRequested);
    }

    #[test]
    fn run_updates_logs_when_finished_status_metadata_update_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_update_metadata_status(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        // Recording the per-source FINISHED status is best-effort: the job still
        // finishes.
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Finished);
    }

    #[test]
    fn cancelled_source_logs_when_status_metadata_update_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_update_metadata_status(true);
        let job_repo = Arc::new(job_repo);
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let job = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, Utc::now());
        job_repo.insert(job.clone()).unwrap();
        job_repo.request_cancellation(job.id).unwrap();
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        let outcome = service.run_updates(job.id);
        assert!(outcome.is_ok(), "a cooperative stop is a partial success");
    }

    #[test]
    fn cancelled_source_logs_when_import_run_fail_fails() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let data_source_repo = Arc::new(MockDataSourceRepository::new(vec![data_source()]));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        import_runs.set_fail_fail(true);
        let job = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, Utc::now());
        job_repo.insert(job.clone()).unwrap();
        job_repo.request_cancellation(job.id).unwrap();
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with_import_runs(
            job_repo.clone(),
            data_source_repo,
            import_runs,
            vec![measured_runtime(t0)],
        );

        let outcome = service.run_updates(job.id);
        assert!(outcome.is_ok(), "a cooperative stop is a partial success");
    }

    #[test]
    fn failed_source_logs_when_status_metadata_update_fails() {
        let mut job_repo = MockJobRepository::new(Vec::new());
        job_repo.set_fail_update_metadata_status(true);
        let job_repo = Arc::new(job_repo);
        let mut data_source_repo = MockDataSourceRepository::new(vec![data_source()]);
        data_source_repo.set_fail_update_imported_until(true);
        let data_source_repo = Arc::new(data_source_repo);
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let service = service_with(
            job_repo.clone(),
            data_source_repo,
            vec![measured_runtime(t0)],
        );

        service.run_if_due();

        // The source update failed and even the FAILED status record failed:
        // the job is still FAILED (the bookkeeping error is only logged).
        let jobs = job_repo.jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, JobStatus::Failed);
    }

    #[test]
    fn logs_overdue_run_details_when_logging_is_enabled() {
        // Enabling a per-thread subscriber forces the otherwise-lazy tracing
        // argument expressions to be evaluated (and thus executed).
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(std::io::sink)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let finished = Utc::now() - Duration::days(2);
            let job_repo = Arc::new(MockJobRepository::new(vec![finished_job_at(
                DATA_SOURCE_UPDATE_JOB_TYPE,
                finished,
            )]));
            let data_source_repo = Arc::new(MockDataSourceRepository::new(Vec::new()));
            let service = service_with(job_repo.clone(), data_source_repo, Vec::new());

            service.run_if_due();

            assert_eq!(job_repo.jobs().len(), 2);
        });
    }

    // -- Analytics read model preload (issue #67) ------------------------------

    /// Records the read-model calls the job makes, so a test can assert *when*
    /// the snapshot is preloaded (success only) and invalidated (failure and
    /// cancellation).
    #[derive(Default)]
    struct RecordingReadModel {
        preloads: Mutex<Vec<(DataSourceId, Uuid)>>,
        invalidations: Mutex<Vec<DataSourceId>>,
        fail_preload: bool,
    }

    impl RecordingReadModel {
        fn failing() -> Self {
            Self {
                fail_preload: true,
                ..Self::default()
            }
        }

        fn preloads(&self) -> Vec<(DataSourceId, Uuid)> {
            self.preloads.lock().unwrap().clone()
        }

        fn invalidations(&self) -> Vec<DataSourceId> {
            self.invalidations.lock().unwrap().clone()
        }
    }

    impl DataSourceAnalyticsReadModelPort for RecordingReadModel {
        fn preload(&self, id: DataSourceId, run_id: Uuid) -> Result<(), DomainError> {
            self.preloads.lock().unwrap().push((id, run_id));
            if self.fail_preload {
                return Err(DomainError::Database("preload failed".to_string()));
            }
            Ok(())
        }

        fn invalidate(&self, id: DataSourceId) -> Result<(), DomainError> {
            self.invalidations.lock().unwrap().push(id);
            Ok(())
        }
    }

    /// A job service wired to a recording read model (and an explicit import-run
    /// repository, so a test can inspect the run the job finalized).
    fn service_recording(
        job_repo: Arc<MockJobRepository>,
        data_source_repo: Arc<MockDataSourceRepository>,
        import_runs: Arc<MemoryImportRunRepository>,
        runtimes: Vec<DataSourceRuntime>,
        read_model: Arc<RecordingReadModel>,
    ) -> DataSourceUpdateService {
        service_with_import_runs(job_repo, data_source_repo, import_runs, runtimes)
            .with_read_model(read_model)
    }

    #[test]
    fn a_successful_source_run_preloads_its_finalized_run() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let import_runs = Arc::new(MemoryImportRunRepository::default());
        let read_model = Arc::new(RecordingReadModel::default());
        let service = service_recording(
            job_repo.clone(),
            Arc::new(MockDataSourceRepository::new(vec![data_source()])),
            import_runs.clone(),
            vec![measured_runtime(t0)],
            read_model.clone(),
        );

        service.run_if_due();

        assert_eq!(job_repo.jobs()[0].status, JobStatus::Finished);
        let preloads = read_model.preloads();
        assert_eq!(preloads.len(), 1, "exactly one preload per successful run");
        let stored_run = import_runs.runs.lock().unwrap()[0].clone();
        assert_eq!(
            preloads[0],
            (stored_run.data_source_id, stored_run.id),
            "the preload names the run the job just finalized"
        );
        assert!(
            stored_run.finished_at.is_some(),
            "the run is finalized before it is preloaded"
        );
        assert!(read_model.invalidations().is_empty());
    }

    #[test]
    fn a_failed_source_run_invalidates_without_preloading() {
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let read_model = Arc::new(RecordingReadModel::default());
        let provider: Arc<dyn DataProvider> = Arc::new(FailingProvider);
        let service = service_recording(
            job_repo.clone(),
            Arc::new(MockDataSourceRepository::new(vec![data_source()])),
            Arc::new(MemoryImportRunRepository::default()),
            vec![runtime(provider)],
            read_model.clone(),
        );

        service.run_if_due();

        assert!(read_model.preloads().is_empty(), "no preload on failure");
        assert_eq!(
            read_model.invalidations(),
            vec![DataSourceId(DataSource::id_from_name("Münster"))],
            "a failed run marks the stored snapshot stale"
        );
    }

    #[test]
    fn a_cancelled_source_run_invalidates_without_preloading() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let read_model = Arc::new(RecordingReadModel::default());
        let job = running_job(DATA_SOURCE_UPDATE_JOB_TYPE, Utc::now());
        job_repo.insert(job.clone()).unwrap();
        job_repo.request_cancellation(job.id).unwrap();

        let service = service_recording(
            job_repo.clone(),
            Arc::new(MockDataSourceRepository::new(vec![data_source()])),
            Arc::new(MemoryImportRunRepository::default()),
            vec![measured_runtime(t0)],
            read_model.clone(),
        );

        let outcome = service.run_updates(job.id);
        service.finalize(job.id, &job.name, outcome);

        assert_eq!(
            job_repo.find_by_id(job.id).unwrap().unwrap().status,
            JobStatus::Cancelled
        );
        assert!(
            read_model.preloads().is_empty(),
            "a cancelled run did not produce complete numbers"
        );
        assert_eq!(
            read_model.invalidations().len(),
            1,
            "a cancelled run still changed data, so the row is stale"
        );
    }

    #[test]
    fn a_failing_preload_does_not_fail_the_successful_run() {
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let job_repo = Arc::new(MockJobRepository::new(Vec::new()));
        let read_model = Arc::new(RecordingReadModel::failing());
        let service = service_recording(
            job_repo.clone(),
            Arc::new(MockDataSourceRepository::new(vec![data_source()])),
            Arc::new(MemoryImportRunRepository::default()),
            vec![measured_runtime(t0)],
            read_model.clone(),
        );

        service.run_if_due();

        assert_eq!(
            job_repo.jobs()[0].status,
            JobStatus::Finished,
            "a read-model failure must not fail the import"
        );
        assert_eq!(read_model.preloads().len(), 1);
    }
}
