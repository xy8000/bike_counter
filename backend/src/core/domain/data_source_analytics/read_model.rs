//! The persisted per-data-source analytics snapshot (issue #67).
//!
//! The numbers the detail page shows are a pure function of a source's
//! stations, channels and already-imported measurements, and they only change
//! when an import runs. Computing them on every request cost ~8 sequential
//! query rounds (including one coverage probe per month of the current year) on
//! the page's critical path. The import job therefore computes them once, when
//! a run finishes, and stores them here; the detail read is a primary-key
//! lookup.
//!
//! A snapshot is only valid for the data it was computed from, so it carries
//! the import run it came from (`last_import`) and `computed_at`. `stale` marks
//! a row whose input changed after the computation (a failed or cancelled
//! import); the next read recomputes and replaces it.

use chrono::{DateTime, Duration, Utc};

use crate::core::domain::data_source::data_source::DataSource;
use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
use crate::core::domain::data_source::import_run::DataImportRun;

use super::DataSourceDetail;

/// One stored per-data-source aggregate row.
#[derive(Debug, Clone)]
pub struct DataSourceAnalyticsSnapshot {
    pub data_source_id: DataSourceId,
    /// Counting stations of the source at computation time.
    pub station_count: usize,
    /// Channels of the source at computation time.
    pub channel_count: usize,
    /// Earliest measurement timestamp across the source's channels.
    pub first_data_at: Option<DateTime<Utc>>,
    /// Latest measurement timestamp across the source's channels.
    pub last_data_at: Option<DateTime<Utc>>,
    /// "Full current year coverage" as checked at `coverage_checked_until`.
    pub has_full_current_year: bool,
    /// The end of the local calendar month current at computation time. The
    /// badge stops being reported once this instant has passed: the coverage
    /// claim was only checked up to that month, and a new month may well be
    /// empty.
    pub coverage_checked_until: Option<DateTime<Utc>>,
    /// The newest import run of the source, as of the computation. This is the
    /// run the snapshot was computed from, so the UI can say "as of run X".
    pub last_import: Option<DataImportRun>,
    /// WARNING provider messages recorded since `last_import` started.
    pub last_import_warnings: i64,
    /// ERROR provider messages recorded since `last_import` started.
    pub last_import_errors: i64,
    /// When the numbers were computed (not when they last changed).
    pub computed_at: DateTime<Utc>,
    /// The input changed after the computation: the row is kept (the last known
    /// numbers are better than none) but must not be served as current.
    pub stale: bool,
}

impl DataSourceAnalyticsSnapshot {
    /// Whether the snapshot may be served as-is: present and not invalidated.
    pub fn is_current(&self) -> bool {
        !self.stale
    }

    /// Whether the snapshot was computed from the **finished** run `run_id`.
    ///
    /// A snapshot computed while the run was still in flight (the on-demand
    /// fallback can run at any time) carries a `RUNNING` run: it must be
    /// recomputed when that run finalizes, so the preload for the same run is
    /// not a no-op.
    pub fn is_finalized_from(&self, run_id: uuid::Uuid) -> bool {
        self.last_import.as_ref().is_some_and(|run| {
            run.id == run_id
                && run.status
                    != crate::core::domain::data_source::import_run::ImportRunStatus::Running
        })
    }

    /// "Full current year coverage" for `now`: the stored answer only covers
    /// the months up to `coverage_checked_until`.
    ///
    /// `Some(true)`/`Some(false)` is a genuinely checked answer that still
    /// covers `now`; `None` means the answer has expired (or no checked-until
    /// instant was stored), so the badge must say "not checked since …" rather
    /// than claim a negative it never verified.
    fn has_full_current_year_at(&self, now: DateTime<Utc>) -> Option<bool> {
        self.coverage_checked_until
            .filter(|checked_until| now < *checked_until)
            .map(|_| self.has_full_current_year)
    }

    /// Builds the detail payload from the stored numbers.
    ///
    /// `has_historical` and `has_real_time` are derived from `now` on purpose:
    /// storing them as booleans would freeze a badge that is defined relative
    /// to the current time.
    pub fn into_detail(self, data_source: DataSource, now: DateTime<Utc>) -> DataSourceDetail {
        let first_data_at = self.first_data_at;
        let last_data_at = self.last_data_at;
        DataSourceDetail {
            data_source,
            station_count: self.station_count,
            channel_count: self.channel_count,
            first_data_at,
            last_data_at,
            has_historical: first_data_at.is_some_and(|first| now - first > Duration::days(365)),
            has_real_time: last_data_at.is_some_and(|last| now - last < Duration::hours(24)),
            has_full_current_year: self.has_full_current_year_at(now),
            coverage_checked_until: self.coverage_checked_until,
            last_import: self.last_import,
            last_import_warnings: self.last_import_warnings,
            last_import_errors: self.last_import_errors,
            aggregates_computed_at: self.computed_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};
    use uuid::Uuid;

    use super::DataSourceAnalyticsSnapshot;
    use crate::core::domain::data_source::data_source::DataSource;
    use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
    use crate::core::domain::data_source::import_run::DataImportRun;

    fn snapshot(now: chrono::DateTime<Utc>) -> DataSourceAnalyticsSnapshot {
        let mut run = DataImportRun::start(
            Uuid::from_u128(0x2),
            DataSourceId(Uuid::from_u128(0x1)),
            None,
            now,
        );
        run.status = crate::core::domain::data_source::import_run::ImportRunStatus::Finished;
        run.finished_at = Some(now);
        DataSourceAnalyticsSnapshot {
            data_source_id: DataSourceId(Uuid::from_u128(0x1)),
            station_count: 2,
            channel_count: 3,
            first_data_at: Some(now - Duration::days(400)),
            last_data_at: Some(now - Duration::hours(1)),
            has_full_current_year: true,
            coverage_checked_until: Some(now + Duration::days(10)),
            last_import: Some(run),
            last_import_warnings: 2,
            last_import_errors: 1,
            computed_at: now,
            stale: false,
        }
    }

    fn data_source() -> DataSource {
        DataSource::new("Münster".to_string(), "provider".to_string())
    }

    #[test]
    fn the_payload_derives_the_time_relative_badges_from_now() {
        let now = Utc::now();
        let detail = snapshot(now).into_detail(data_source(), now);
        assert!(detail.has_historical, "first data is older than a year");
        assert!(detail.has_real_time, "last data is an hour old");
        assert_eq!(
            detail.has_full_current_year,
            Some(true),
            "the checked answer still covers the current month"
        );
        assert_eq!(
            detail.coverage_checked_until,
            snapshot(now).coverage_checked_until
        );
        assert_eq!(detail.aggregates_computed_at, now);
        assert_eq!(detail.station_count, 2);
    }

    #[test]
    fn a_computation_in_an_earlier_month_stops_claiming_year_coverage() {
        let computed = Utc::now() - Duration::days(40);
        let detail = snapshot(computed).into_detail(data_source(), Utc::now());
        assert_eq!(
            detail.has_full_current_year, None,
            "coverage was only checked up to the month of `computed`, so the \
             answer is not a verified negative"
        );
    }

    #[test]
    fn a_checked_negative_stays_a_negative() {
        let now = Utc::now();
        let mut row = snapshot(now);
        row.has_full_current_year = false;
        let detail = row.into_detail(data_source(), now);
        assert_eq!(
            detail.has_full_current_year,
            Some(false),
            "a checked negative within its month is reported as such"
        );
    }

    #[test]
    fn a_row_without_a_checked_until_instant_is_not_checked() {
        let now = Utc::now();
        let mut row = snapshot(now);
        row.coverage_checked_until = None;
        let detail = row.into_detail(data_source(), now);
        assert_eq!(detail.has_full_current_year, None);
    }

    #[test]
    fn an_old_last_data_point_is_not_real_time() {
        let now = Utc::now();
        let mut row = snapshot(now);
        row.last_data_at = Some(now - Duration::days(2));
        assert!(!row.clone().into_detail(data_source(), now).has_real_time);
    }

    #[test]
    fn a_row_without_stations_reports_no_badges() {
        let now = Utc::now();
        let mut row = snapshot(now);
        row.first_data_at = None;
        row.last_data_at = None;
        let detail = row.into_detail(data_source(), now);
        assert!(!detail.has_historical);
        assert!(!detail.has_real_time);
    }

    #[test]
    fn the_stored_row_is_only_served_when_not_stale() {
        let now = Utc::now();
        assert!(snapshot(now).is_current());
        let mut stale = snapshot(now);
        stale.stale = true;
        assert!(!stale.is_current());
    }

    #[test]
    fn the_snapshot_names_the_finished_run_it_came_from() {
        let now = Utc::now();
        assert!(snapshot(now).is_finalized_from(Uuid::from_u128(0x2)));
        let mut never_imported = snapshot(now);
        never_imported.last_import = None;
        assert!(!never_imported.is_finalized_from(Uuid::from_u128(0x2)));
    }

    #[test]
    fn a_snapshot_of_a_still_running_run_is_not_finalized_for_it() {
        let now = Utc::now();
        let row = snapshot(now);
        assert!(row.is_finalized_from(Uuid::from_u128(0x2)));
        assert!(
            !row.is_finalized_from(Uuid::from_u128(0x3)),
            "a different run is not covered"
        );

        let mut running = snapshot(now);
        running.last_import.as_mut().unwrap().status =
            crate::core::domain::data_source::import_run::ImportRunStatus::Running;
        assert!(
            !running.is_finalized_from(Uuid::from_u128(0x2)),
            "a row stored mid-run must be recomputed when the run finishes"
        );
    }
}
