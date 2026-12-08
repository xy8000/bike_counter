use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::measurement::{Measurement, value_objects};
use crate::core::domain::error::DomainError;

/// The earliest and latest measurement timestamp across the whole history.
pub type MeasurementBounds = (DateTime<Utc>, DateTime<Utc>);

/// One fixed-width time-bucket of an aggregate sum: the bucket start (UTC) and
/// the total value across the requested channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeBucket {
    pub start: DateTime<Utc>,
    pub total: i64,
}

/// One time-bucket restricted to a single channel (per-channel series).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelBucket {
    pub channel_id: Uuid,
    pub start: DateTime<Utc>,
    pub total: i64,
}

/// Total per ISO weekday (1 = Monday .. 7 = Sunday) over a window, with the
/// number of that weekday's local days the total aggregates.
///
/// `total` is a **sum over every occurrence** of the weekday in the window —
/// the radar chart's documented semantics — so a rider-facing per-day figure
/// needs `days` as its denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekdayTotal {
    pub weekday: u8,
    pub total: i64,
    /// The weekday's local days the total aggregates (`0` when the aggregation
    /// cannot count them, e.g. a rollup row that carries no per-day detail).
    pub days: u32,
}

/// Total per local hour of day (0 = midnight .. 23 = 23:00) over a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HourTotal {
    pub hour: u8,
    pub total: i64,
}

/// One hour-of-day total restricted to a single channel (per-channel hour
/// radar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelHourTotal {
    pub channel_id: Uuid,
    pub hour: u8,
    pub total: i64,
}

/// Total per channel over a window (pie chart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelTotal {
    pub channel_id: Uuid,
    pub total: i64,
}

/// Total per local calendar month (year + ISO month 1..=12) over the whole
/// history of the requested channels (monthly bar chart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthTotal {
    pub year: i32,
    pub month: u8,
    pub total: i64,
}

/// One weekday-of-day total restricted to a single channel (per-channel weekday
/// radar over wide buckets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelWeekdayTotal {
    pub channel_id: Uuid,
    pub weekday: u8,
    pub total: i64,
}

/// The alignment of the time-series buckets for the detail/summary graphs.
///
/// The fixed timeframes use fixed-width `date_bin` buckets; the custom
/// "Individual" date range derives its granularity from the range length and
/// uses calendar-aligned `date_trunc` buckets for day/week/month/quarter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketGranularity {
    /// Fixed-width buckets of `seconds`, aligned to `origin` (the `date_bin`
    /// path; 15 minutes / 1 hour / 1 day for the fixed timeframes).
    Fixed { seconds: i64 },
    /// Calendar-aligned day (local midnight, `date_trunc('day')`).
    Day,
    /// Calendar-aligned ISO week (local Monday, `date_trunc('week')`).
    Week,
    /// Calendar-aligned month (`date_trunc('month')`).
    Month,
    /// Calendar-aligned quarter (`date_trunc('quarter')`).
    Quarter,
}

/// The latest measurement timestamp of one channel (empty when the channel has
/// no measurements at all), used to decide whether a station still has "current"
/// data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelLatest {
    pub channel_id: Uuid,
    pub timestamp: DateTime<Utc>,
}

/// The earliest measurement timestamp of one channel (empty when the channel has
/// no measurements at all), used to decide whether a station was introduced
/// before a window started (the Bike-Trends "exclude new stations" predicate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelFirst {
    pub channel_id: Uuid,
    pub timestamp: DateTime<Utc>,
}

/// The earliest and latest measurement timestamp of one channel, read from the
/// pre-aggregated bounds table so the "new station" predicate never scans the raw
/// history. Only channels that have at least one measurement are returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelBounds {
    pub channel_id: Uuid,
    pub first: DateTime<Utc>,
    pub last: DateTime<Utc>,
    /// The coarsest native bucket width (seconds) of the channel's rows, read
    /// from the rollup-maintained bounds aggregate. `None` when the width is not
    /// known yet (the rollup job has not reached the channel, or the channel has
    /// no rows): the analytics then keep their pre-clamping behaviour.
    pub resolution_seconds: Option<i64>,
}

pub trait MeasurementRepository {
    /// Saves a single measurement (test-only: the import path uses `save_batch`).
    #[cfg(test)]
    fn save(&self, measurement: Measurement) -> Result<(), DomainError>;
    /// Inserts a batch idempotently and returns the number of rows actually
    /// inserted (rows skipped by `ON CONFLICT DO NOTHING` are not counted).
    fn save_batch(&self, measurements: Vec<Measurement>) -> Result<u64, DomainError>;
    fn find_by_id(&self, id: value_objects::Id) -> Result<Measurement, DomainError>;
    /// Reads every measurement of one channel (test-only: production reads use
    /// the paginated/aggregated queries below).
    #[cfg(test)]
    fn find_by_channel_id(
        &self,
        channel_id: value_objects::ChannelId,
    ) -> Result<Vec<Measurement>, DomainError>;

    /// Returns up to `limit` rows for `offset`-based pagination, newest first,
    /// optionally restricted to one channel. The caller passes `limit + 1` to
    /// detect a following page.
    fn find_page(
        &self,
        channel_id: Option<value_objects::ChannelId>,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Measurement>, DomainError>;

    /// Sums `value` for every measurement with `from <= timestamp <= to` across
    /// the given channels. An empty slice sums to 0.
    ///
    /// `resolution_seconds` restricts the sum to a single resolution; `None`
    /// sums all rows (the legacy behaviour, correct for single-resolution
    /// sources).
    ///
    /// Test-only: production reads aggregate per channel through
    /// [`sum_by_channel`](Self::sum_by_channel) /
    /// [`sum_daily_by_channel`](Self::sum_daily_by_channel).
    #[cfg(test)]
    fn sum(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<i64, DomainError>;

    /// Sums `value` into buckets aligned to `granularity`. Fixed-width
    /// granularities are aligned to `origin` (a UTC instant; the local bucket
    /// boundaries are computed in `timezone`, so they follow the local DST
    /// rules); calendar granularities use `date_trunc` in `timezone`. Only
    /// buckets that actually contain measurements are returned — **no zero
    /// filling**.
    ///
    /// `resolution_seconds` restricts the aggregation to a single resolution;
    /// `None` sums all rows.
    /// Test-only counterpart of [`sum_buckets_by_channel`](Self::sum_buckets_by_channel)
    /// that sums across channels instead of per channel.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn sum_buckets(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        granularity: BucketGranularity,
        origin: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<TimeBucket>, DomainError>;

    /// Like [`sum_buckets`](Self::sum_buckets) but grouped per channel, so each
    /// returned row carries its `channel_id` (used for the per-channel series).
    #[allow(clippy::too_many_arguments)]
    fn sum_buckets_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        granularity: BucketGranularity,
        origin: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelBucket>, DomainError>;

    /// Sums `value` per ISO weekday (1 = Monday .. 7 = Sunday) over the window
    /// (used for the weekday radar chart). Only the raw-vs-rollup parity test
    /// reads it; the per-channel variant below is the production path.
    #[cfg(test)]
    fn sum_weekdays(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<WeekdayTotal>, DomainError>;

    /// Like [`sum_weekdays`](Self::sum_weekdays) but grouped per channel, so
    /// each returned row carries its `channel_id` (used for the per-channel
    /// weekday radar when the buckets are wider than a day). Defaults to empty
    /// so bucket-unaware mocks need no override.
    fn sum_weekdays_by_channel(
        &self,
        _from: DateTime<Utc>,
        _to: DateTime<Utc>,
        _timezone: &str,
        _channel_ids: &[value_objects::ChannelId],
        _resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelWeekdayTotal>, DomainError> {
        Ok(Vec::new())
    }

    /// Sums `value` per local hour of day (0 = midnight .. 23 = 23:00) over the
    /// window (used for the hour-of-day radar chart).
    fn sum_hours(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<HourTotal>, DomainError>;

    /// Like [`sum_hours`](Self::sum_hours) but grouped per channel, so each
    /// returned row carries its `channel_id` (used for the per-channel hour
    /// radar).
    fn sum_hours_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelHourTotal>, DomainError>;

    /// Sums `value` per channel over the window (used for the channel pie).
    fn sum_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelTotal>, DomainError>;

    /// Sums `value` per local calendar month (year + ISO month 1..=12) over the
    /// whole history of the requested channels (used for the monthly bar chart).
    fn sum_by_month(
        &self,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<MonthTotal>, DomainError>;

    /// Whether at least one measurement exists within each of the given half-open
    /// `[from, to)` windows for the data source (across all of its channels). The
    /// caller passes one window per local calendar month of the current year, so
    /// the "full current year coverage" badge needs no aggregation over the
    /// source's whole current-year data: every window is answered with an index
    /// seek that stops at the first hit.
    ///
    /// Defaults to `false` for every window so in-memory doubles that never
    /// exercise this need no change.
    fn has_measurements_in_windows(
        &self,
        _data_source_id: crate::core::domain::counting_stations::counting_station::value_objects::DataSourceId,
        _windows: &[(DateTime<Utc>, DateTime<Utc>)],
    ) -> Result<Vec<bool>, DomainError> {
        Ok(vec![false; _windows.len()])
    }

    /// The latest measurement timestamp per channel, only for channels with at
    /// least one measurement. Used to decide whether a station still has
    /// "current" data. Defaults to empty so recency-unaware mocks need no
    /// override.
    fn latest_by_channel(
        &self,
        _channel_ids: &[value_objects::ChannelId],
    ) -> Result<Vec<ChannelLatest>, DomainError> {
        Ok(Vec::new())
    }

    /// The earliest measurement timestamp per channel, only for channels with at
    /// least one measurement. Used to decide whether a station was introduced
    /// before a window started (the Bike-Trends "exclude new stations"
    /// predicate). Defaults to empty so recency-unaware mocks need no override.
    fn earliest_by_channel(
        &self,
        _channel_ids: &[value_objects::ChannelId],
    ) -> Result<Vec<ChannelFirst>, DomainError> {
        Ok(Vec::new())
    }

    /// The earliest and latest measurement timestamp per channel, read from the
    /// pre-aggregated bounds table. The analytics call this instead of
    /// [`earliest_by_channel`](Self::earliest_by_channel) (and the import
    /// staleness check instead of [`latest_by_channel`](Self::latest_by_channel)),
    /// so the exclude-new-stations path is a single indexed lookup per channel
    /// rather than a raw walk of the channel's whole history.
    ///
    /// Defaults to merging [`earliest_by_channel`](Self::earliest_by_channel) and
    /// [`latest_by_channel`](Self::latest_by_channel), so rollup-unaware doubles
    /// keep working unchanged.
    fn channel_bounds(
        &self,
        channel_ids: &[value_objects::ChannelId],
    ) -> Result<Vec<ChannelBounds>, DomainError> {
        let firsts: std::collections::HashMap<Uuid, DateTime<Utc>> = self
            .earliest_by_channel(channel_ids)?
            .into_iter()
            .map(|row| (row.channel_id, row.timestamp))
            .collect();
        let lasts: std::collections::HashMap<Uuid, DateTime<Utc>> = self
            .latest_by_channel(channel_ids)?
            .into_iter()
            .map(|row| (row.channel_id, row.timestamp))
            .collect();
        let mut ids: Vec<Uuid> = firsts.keys().chain(lasts.keys()).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        let mut bounds = Vec::with_capacity(ids.len());
        for id in ids {
            // A double that only overrides one of the two sides still yields
            // usable bounds: the missing edge mirrors the present one.
            let first = firsts.get(&id).or_else(|| lasts.get(&id)).copied();
            let last = lasts.get(&id).or_else(|| firsts.get(&id)).copied();
            if let (Some(first), Some(last)) = (first, last) {
                bounds.push(ChannelBounds {
                    channel_id: id,
                    first,
                    last,
                    // The raw fallback has no pre-aggregated width: the native
                    // resolution stays unknown, so no clamping is applied.
                    resolution_seconds: None,
                });
            }
        }
        Ok(bounds)
    }

    /// Sums `value` over `[from, to]` from the daily rollup, for windows that are
    /// whole local days in `timezone`.
    ///
    /// Defaults to the raw [`sum`](Self::sum) so rollup-unaware doubles behave
    /// identically. Test-only: the overview metrics batch their per-channel
    /// windows through [`sum_daily_by_channel`](Self::sum_daily_by_channel), so
    /// nothing in production calls the single-total variant any more.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn sum_daily(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<i64, DomainError> {
        let _ = timezone;
        self.sum(from, to, channel_ids, resolution_seconds)
    }

    /// Like [`sum_daily`](Self::sum_daily) but grouped per channel, so each
    /// returned row carries its `channel_id` (used for the per-station
    /// `bikes_last_day` totals).
    ///
    /// Defaults to the raw [`sum_by_channel`](Self::sum_by_channel).
    #[allow(clippy::too_many_arguments)]
    fn sum_daily_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelTotal>, DomainError> {
        let _ = timezone;
        self.sum_by_channel(from, to, channel_ids, resolution_seconds)
    }

    /// Whether the one-time rollup backfill has already completed. Until it has,
    /// the analytics must read the raw table (the pre-rollup behaviour) so a fresh
    /// deploy serves correct numbers instead of zeros while the rollups are still
    /// being built. Defaults to `true` so rollup-unaware doubles read raw.
    ///
    /// Implementations may answer from a short-lived cache: the answer may lag a
    /// database-side change by up to a few seconds, and callers must not treat it
    /// as a transaction-consistent read.
    fn rollups_ready(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    /// Records that the one-time rollup backfill completed, switching the
    /// analytics reads over to the rollups. Defaults to a no-op.
    fn mark_rollups_ready(&self) -> Result<(), DomainError> {
        Ok(())
    }

    /// Whether this deployment has already run the one-time fill of
    /// [`ChannelBounds::resolution_seconds`] for the channels the rollup job had
    /// not reached when the column was introduced. Recorded in the rollup job's
    /// own state row, so the job never has to probe the bounds it is filling.
    ///
    /// Defaults to `true` so rollup-unaware doubles never attempt the fill.
    fn resolution_widths_filled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    /// Fills the still-unknown channel widths once from the rollup that already
    /// carries every per-row width, and records that the fill ran. The decision
    /// to call this belongs to the rollup job's backfill phase; the statement
    /// itself (and the atomic marker flip) belongs to the adapter. Returns how
    /// many bounds rows were filled.
    ///
    /// Idempotent: it only ever writes rows whose width is still unknown, so a
    /// rebuild that re-arms the state row can run it again safely. Defaults to a
    /// no-op.
    fn fill_resolution_widths(&self) -> Result<u64, DomainError> {
        Ok(0)
    }

    /// The earliest and latest measurement timestamp across the whole history,
    /// used by the rollup job to run a full backfill on its first run. Defaults
    /// to `None` so rollup-unaware mocks need no change.
    fn measurement_bounds(&self) -> Result<Option<MeasurementBounds>, DomainError> {
        Ok(None)
    }

    /// Rebuilds the hourly/daily rollups for every whole station-local calendar
    /// day that overlaps the half-open `[from, to)` range. The adapter recomputes
    /// the affected local buckets from the raw rows and upserts them, so the
    /// operation is idempotent and safe to run incrementally after an import; the
    /// range is widened internally so a mid-day boundary never leaves a partially
    /// re-aggregated day behind.
    ///
    /// Defaults to a no-op so rollup-unaware mocks need no change.
    fn refresh_rollups(&self, _from: DateTime<Utc>, _to: DateTime<Utc>) -> Result<(), DomainError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::domain::counting_stations::counting_station::value_objects::DataSourceId;

    /// A repository that relies entirely on the trait's default methods, as an
    /// in-memory double written before the rollup/bounds work does. `sum` and
    /// `sum_by_channel` are the only overrides the defaults delegate to, so they
    /// return a recognizable sentinel.
    struct DefaultsOnly;

    impl MeasurementRepository for DefaultsOnly {
        fn save(&self, _measurement: Measurement) -> Result<(), DomainError> {
            unimplemented!()
        }

        fn save_batch(&self, _measurements: Vec<Measurement>) -> Result<u64, DomainError> {
            unimplemented!()
        }

        fn find_by_id(&self, _id: value_objects::Id) -> Result<Measurement, DomainError> {
            unimplemented!()
        }

        fn find_by_channel_id(
            &self,
            _channel_id: value_objects::ChannelId,
        ) -> Result<Vec<Measurement>, DomainError> {
            unimplemented!()
        }

        fn find_page(
            &self,
            _channel_id: Option<value_objects::ChannelId>,
            _offset: usize,
            _limit: usize,
        ) -> Result<Vec<Measurement>, DomainError> {
            unimplemented!()
        }

        fn sum(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<i64, DomainError> {
            Ok(42)
        }

        fn sum_buckets(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _granularity: BucketGranularity,
            _origin: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<TimeBucket>, DomainError> {
            unimplemented!()
        }

        fn sum_buckets_by_channel(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _granularity: BucketGranularity,
            _origin: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<ChannelBucket>, DomainError> {
            unimplemented!()
        }

        fn sum_weekdays(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<WeekdayTotal>, DomainError> {
            unimplemented!()
        }

        fn sum_hours(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<HourTotal>, DomainError> {
            unimplemented!()
        }

        fn sum_hours_by_channel(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            _timezone: &str,
            _channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<ChannelHourTotal>, DomainError> {
            unimplemented!()
        }

        fn sum_by_channel(
            &self,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
            channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<ChannelTotal>, DomainError> {
            Ok(vec![ChannelTotal {
                channel_id: channel_ids[0].0,
                total: 7,
            }])
        }

        fn sum_by_month(
            &self,
            _timezone: &str,
            _channel_ids: &[value_objects::ChannelId],
            _resolution_seconds: Option<i64>,
        ) -> Result<Vec<MonthTotal>, DomainError> {
            unimplemented!()
        }
    }

    #[test]
    fn default_methods_keep_rollup_unaware_repositories_working() {
        let repository = DefaultsOnly;
        let now = DateTime::from_timestamp(0, 0).unwrap();
        let ids = vec![value_objects::ChannelId(Uuid::from_u128(1))];

        // Rollup maintenance uses safe no-ops, and an unaware repository counts as
        // ready so the analytics keep their pre-rollup behaviour.
        assert!(repository.rollups_ready().unwrap());
        assert!(repository.mark_rollups_ready().is_ok());
        assert!(
            repository.resolution_widths_filled().unwrap(),
            "an unaware repository counts as filled, so the job never fills it"
        );
        assert_eq!(
            repository.fill_resolution_widths().unwrap(),
            0,
            "the fill is a no-op double"
        );
        assert!(repository.measurement_bounds().unwrap().is_none());
        assert!(repository.refresh_rollups(now, now).is_ok());

        // Bounds probes default to empty rather than an error.
        assert!(repository.channel_bounds(&ids).unwrap().is_empty());
        assert!(repository.earliest_by_channel(&ids).unwrap().is_empty());
        assert!(repository.latest_by_channel(&ids).unwrap().is_empty());
        assert!(
            repository
                .sum_weekdays_by_channel(now, now, "UTC", &ids, None)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            repository
                .has_measurements_in_windows(DataSourceId(Uuid::from_u128(2)), &[(now, now)])
                .unwrap(),
            vec![false]
        );

        // The rollup-backed reads delegate to their raw counterparts.
        assert_eq!(
            repository.sum_daily(now, now, "UTC", &ids, None).unwrap(),
            42
        );
        let per_channel = repository
            .sum_daily_by_channel(now, now, "UTC", &ids, None)
            .unwrap();
        assert_eq!(per_channel.len(), 1);
        assert_eq!(per_channel[0].total, 7);
    }
}
