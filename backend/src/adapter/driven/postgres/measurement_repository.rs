use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use postgres::types::ToSql;
use uuid::Uuid;

use crate::core::domain::error::DomainError;
use crate::core::domain::measurements::measurement::{Measurement, value_objects};
use crate::core::domain::measurements::repository_port::{
    BucketGranularity, ChannelBounds, ChannelBucket, ChannelFirst, ChannelHourTotal, ChannelLatest,
    ChannelTotal, ChannelWeekdayTotal, HourTotal, MeasurementBounds, MeasurementRepository,
    MonthTotal,
};
#[cfg(test)]
use crate::core::domain::measurements::repository_port::{TimeBucket, WeekdayTotal};

use super::pool::PgPool;

/// How long an observed `measurement_rollup_state.backfilled` stays fresh.
///
/// The flag is **not** write-once: a rebuild sets it back to `false` (that is how
/// #76 expresses "rebuild"), and an operator can flip it from a SQL session at any
/// time. An unbounded cache would keep serving the rollups after they had been
/// truncated, so the answer expires instead — the steady state still skips the
/// query, and a database-side change is honoured within this window.
const READINESS_TTL: Duration = Duration::from_secs(5);

pub struct PostgresMeasurementRepository {
    pool: PgPool,
    /// The last observed `backfilled` value and when it was observed. Read at most
    /// once per `readiness_ttl` instead of once per analytics query.
    readiness: ReadinessCache,
    readiness_ttl: Duration,
}

/// A single-slot cache with an age, so a stale answer can be recognised instead of
/// trusted forever. Kept separate from the repository so the expiry logic is
/// testable without a database.
#[derive(Default)]
struct ReadinessCache {
    entry: Mutex<Option<(Instant, bool)>>,
}

impl ReadinessCache {
    /// The cached answer, when it is younger than `ttl`.
    fn get(&self, now: Instant, ttl: Duration) -> Option<bool> {
        let entry = *self.lock();
        entry.and_then(|(at, ready)| (now.saturating_duration_since(at) < ttl).then_some(ready))
    }

    /// Records an answer as observed at `now`.
    ///
    /// Observations are not applied in order — a read that started before
    /// `mark_rollups_ready` can finish after it — so an older observation never
    /// replaces a newer one. Without this, a slow read could put `false` back over
    /// the write-through and needlessly re-run a full backfill.
    fn store(&self, now: Instant, ready: bool) {
        let mut entry = self.lock();
        if entry.is_some_and(|(at, _)| at > now) {
            return;
        }
        *entry = Some((now, ready));
    }

    /// Recovers the last observed entry from a poisoned lock. That entry is still
    /// TTL-bounded, so recovering it can never produce an unbounded stale answer —
    /// and nothing in the critical section can panic, so this branch is defensive.
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<(Instant, bool)>> {
        self.entry.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PostgresMeasurementRepository {
    pub fn new(pool: &PgPool) -> Self {
        Self {
            pool: pool.clone(),
            readiness: ReadinessCache::default(),
            readiness_ttl: READINESS_TTL,
        }
    }

    /// Whether the one-time rollup backfill has completed, consulting the cached
    /// answer while it is fresh and otherwise the state row.
    fn is_rollups_ready(&self) -> Result<bool, DomainError> {
        let now = Instant::now();
        if let Some(ready) = self.readiness.get(now, self.readiness_ttl) {
            return Ok(ready);
        }
        let ready = self.read_backfilled()?;
        self.readiness.store(now, ready);
        Ok(ready)
    }

    /// `measurement_rollup_state.backfilled` straight from the row. A missing state
    /// row is treated as "not ready", so an older database keeps the raw path.
    fn read_backfilled(&self) -> Result<bool, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let row = client
            .query_opt(
                "SELECT backfilled FROM measurement_rollup_state WHERE id = 1",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(row.is_some_and(|row| row.get::<_, bool>(0)))
    }

    /// The source a bucket query should read: the rollup only once the backfill
    /// has completed, otherwise the raw table (so a fresh deploy serves correct
    /// numbers instead of zeros while the rollups are still being built).
    fn effective_bucket_source(
        &self,
        granularity: BucketGranularity,
    ) -> Result<BucketSource, DomainError> {
        if self.is_rollups_ready()? {
            Ok(bucket_source(granularity))
        } else {
            Ok(BucketSource::Raw)
        }
    }

    /// The hour-of-day radar over the raw table, used until the rollup backfill
    /// has completed.
    fn sum_hours_raw(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<HourTotal>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT EXTRACT(HOUR FROM (timestamp AT TIME ZONE $2))::int AS hour, \
                        COALESCE(SUM(value), 0)::bigint AS total \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) AND timestamp >= $3 AND timestamp <= $4 \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY hour \
                 ORDER BY hour",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(rows
            .into_iter()
            .map(|row| HourTotal {
                hour: row.get::<_, i32>(0) as u8,
                total: row.get(1),
            })
            .collect())
    }

    /// Per-channel hour-of-day radar over the raw table (rollup cold-start path).
    fn sum_hours_by_channel_raw(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelHourTotal>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT channel_id, \
                        EXTRACT(HOUR FROM (timestamp AT TIME ZONE $2))::int AS hour, \
                        COALESCE(SUM(value), 0)::bigint AS total \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) AND timestamp >= $3 AND timestamp <= $4 \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY channel_id, hour \
                 ORDER BY channel_id, hour",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(rows
            .into_iter()
            .map(|row| ChannelHourTotal {
                channel_id: row.get(0),
                hour: row.get::<_, i32>(1) as u8,
                total: row.get(2),
            })
            .collect())
    }

    /// The weekday radar over the raw table, used until the rollup backfill has
    /// completed (test-only: only the rollup-parity test reads it).
    #[cfg(test)]
    fn sum_weekdays_raw(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<WeekdayTotal>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT EXTRACT(ISODOW FROM (timestamp AT TIME ZONE $2))::int AS weekday, \
                        COALESCE(SUM(value), 0)::bigint AS total \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) AND timestamp >= $3 AND timestamp <= $4 \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY weekday \
                 ORDER BY weekday",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(rows
            .into_iter()
            .map(|row| WeekdayTotal {
                weekday: row.get::<_, i32>(0) as u8,
                total: row.get(1),
                // This aggregate only feeds the raw-vs-rollup parity test, which
                // compares totals; the radar's day count is derived above the
                // repository (see `weekday_totals` / `weekday_occurrences`).
                days: 0,
            })
            .collect())
    }

    /// Per-channel weekday radar over the raw table (rollup cold-start path).
    fn sum_weekdays_by_channel_raw(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelWeekdayTotal>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT channel_id, \
                        EXTRACT(ISODOW FROM (timestamp AT TIME ZONE $2))::int AS weekday, \
                        COALESCE(SUM(value), 0)::bigint AS total \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) AND timestamp >= $3 AND timestamp <= $4 \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY channel_id, weekday \
                 ORDER BY channel_id, weekday",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(rows
            .into_iter()
            .map(|row| ChannelWeekdayTotal {
                channel_id: row.get(0),
                weekday: row.get::<_, i32>(1) as u8,
                total: row.get(2),
            })
            .collect())
    }

    /// The monthly bar chart over the raw table (rollup cold-start path).
    fn sum_months_raw(
        &self,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<MonthTotal>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT EXTRACT(YEAR FROM (timestamp AT TIME ZONE $2))::int AS year, \
                        EXTRACT(MONTH FROM (timestamp AT TIME ZONE $2))::int AS month, \
                        COALESCE(SUM(value), 0)::bigint AS total \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND ($3::bigint IS NULL OR resolution_seconds = $3::bigint) \
                 GROUP BY year, month \
                 ORDER BY year, month",
                &[&channel_uuids, &timezone, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(rows
            .into_iter()
            .map(|row| MonthTotal {
                year: row.get(0),
                month: row.get::<_, i32>(1) as u8,
                total: row.get(2),
            })
            .collect())
    }
}

/// Builds the SQL for the bucket queries, shared by `sum_buckets` and
/// `sum_buckets_by_channel`. The bound parameters are built inline by the
/// callers, where the owned `from`/`to`/`origin`/`resolution_seconds` values
/// live (so their references stay valid through the query call).
///
/// `Fixed` granularity uses `date_bin` aligned to `origin` (parameters `$2`
/// interval seconds and `$4` origin); the calendar granularities use
/// `date_trunc` (the timezone moves to `$2`, with no seconds/origin
/// parameters). `with_channel` selects the per-channel variant (adds
/// `channel_id` to the SELECT and GROUP BY).
fn buckets_sql(granularity: BucketGranularity, with_channel: bool) -> String {
    match granularity {
        BucketGranularity::Fixed { .. } => {
            let select = if with_channel {
                "SELECT channel_id, \
                   (date_bin(make_interval(secs => $2::float8), \
                             (timestamp AT TIME ZONE $3), \
                             ($4::timestamptz AT TIME ZONE $3)) \
                    AT TIME ZONE $3) AS bucket, \
                   COALESCE(SUM(value), 0)::bigint AS total"
            } else {
                "SELECT \
                   (date_bin(make_interval(secs => $2::float8), \
                             (timestamp AT TIME ZONE $3), \
                             ($4::timestamptz AT TIME ZONE $3)) \
                    AT TIME ZONE $3) AS bucket, \
                   COALESCE(SUM(value), 0)::bigint AS total"
            };
            let group_by = if with_channel {
                "channel_id, bucket"
            } else {
                "bucket"
            };
            format!(
                "{select} \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) AND timestamp >= $5 AND timestamp <= $6 \
                   AND ($7::bigint IS NULL OR resolution_seconds = $7::bigint) \
                 GROUP BY {group_by} \
                 ORDER BY {group_by}"
            )
        }
        BucketGranularity::Day
        | BucketGranularity::Week
        | BucketGranularity::Month
        | BucketGranularity::Quarter => {
            let unit = match granularity {
                BucketGranularity::Day => "day",
                BucketGranularity::Week => "week",
                BucketGranularity::Month => "month",
                BucketGranularity::Quarter => "quarter",
                BucketGranularity::Fixed { .. } => unreachable!(),
            };
            let select = if with_channel {
                format!(
                    "SELECT channel_id, \
                       (date_trunc('{unit}', (timestamp AT TIME ZONE $2)) AT TIME ZONE $2)::timestamptz AS bucket, \
                       COALESCE(SUM(value), 0)::bigint AS total"
                )
            } else {
                format!(
                    "SELECT \
                       (date_trunc('{unit}', (timestamp AT TIME ZONE $2)) AT TIME ZONE $2)::timestamptz AS bucket, \
                       COALESCE(SUM(value), 0)::bigint AS total"
                )
            };
            let group_by = if with_channel {
                "channel_id, bucket"
            } else {
                "bucket"
            };
            format!(
                "{select} \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) AND timestamp >= $3 AND timestamp <= $4 \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY {group_by} \
                 ORDER BY {group_by}"
            )
        }
    }
}

const SECONDS_PER_DAY: i64 = 24 * 60 * 60;

/// Transaction-scoped advisory-lock key serializing every rollup refresh. The
/// scheduled backfill and the post-import refresh run concurrently by design, so
/// without this they can deadlock or re-insert the same bucket between one
/// transaction's delete and insert.
const ROLLUP_REFRESH_LOCK_KEY: i64 = 0x726f_6c6c_7570;

/// Margin (hours) added to both ends of a rollup refresh range so every
/// station-local calendar day that overlaps the range is fully covered. 38 h
/// bounds a local day (up to 24 h) plus the widest UTC offset (14 h); 40 h keeps
/// a small safety buffer.
const ROLLUP_REFRESH_MARGIN_HOURS: i64 = 40;

/// Rows per `INSERT` statement inside `save_batch`.
///
/// A source-level batch can be large (Hamburg serves up to 1000 five-minute rows
/// per field) and every row also costs one overlap-guard trigger lookup plus
/// three index writes. Writing the batch in bounded statements keeps each
/// statement's runtime predictable on slow storage instead of letting one
/// statement blow the connection's `statement_timeout` (plan 172).
const MEASUREMENT_INSERT_CHUNK_ROWS: usize = 250;

/// Lifts the pool's request-scoped `statement_timeout` for the remainder of the
/// current transaction.
///
/// The pool applies `statement_timeout` to every connection so a runaway request
/// query cannot pin a connection (plan 164, workstream E1). Background
/// maintenance statements — an import batch or a rollup rebuild — legitimately
/// run longer than a request budget and were cancelled with SQLSTATE 57014 on
/// larger data sets (plan 172). `SET LOCAL` scopes the exemption to the caller's
/// transaction, so request queries on the same pooled connection keep the
/// configured guard; the maintenance work stays bounded by the rows/range it was
/// asked to process.
fn exempt_transaction_from_statement_timeout(
    transaction: &mut postgres::Transaction<'_>,
) -> Result<(), DomainError> {
    transaction
        .execute("SET LOCAL statement_timeout = 0", &[])
        .map_err(|error| DomainError::Database(super::db_error(&error)))?;
    Ok(())
}

/// Which backing table a bucket query reads from.
enum BucketSource {
    /// The daily rollup (calendar granularities and fixed daily buckets).
    Daily,
    /// The raw measurements table (sub-daily fixed buckets).
    Raw,
}

/// Selects the backing table for a bucket query. Calendar granularities
/// (`day`/`week`/`month`/`quarter`) and fixed buckets at least one day wide are
/// served by the daily rollup; narrower fixed buckets (5/15/30 minutes, hourly)
/// stay on the raw measurements.
fn bucket_source(granularity: BucketGranularity) -> BucketSource {
    match granularity {
        BucketGranularity::Fixed { seconds } if seconds >= SECONDS_PER_DAY => BucketSource::Daily,
        BucketGranularity::Day
        | BucketGranularity::Week
        | BucketGranularity::Month
        | BucketGranularity::Quarter => BucketSource::Daily,
        BucketGranularity::Fixed { .. } => BucketSource::Raw,
    }
}

/// Builds the daily-rollup bucket SQL. `local_date` is already the channel's
/// station-local calendar date, so the bucket start is reconstructed with
/// `date_trunc` on the date (matching the raw query's `date_trunc` on the local
/// timestamp) and converted back to `timestamptz` in the request timezone.
/// Parameter order: `$1` channel ids, `$2` timezone, `$3` from, `$4` to,
/// `$5` optional resolution.
fn daily_buckets_sql(granularity: BucketGranularity, with_channel: bool) -> String {
    let bucket = match granularity {
        BucketGranularity::Fixed { .. } | BucketGranularity::Day => {
            "(local_date::timestamp AT TIME ZONE $2)::timestamptz"
        }
        BucketGranularity::Week => {
            "(date_trunc('week', local_date::timestamp) AT TIME ZONE $2)::timestamptz"
        }
        BucketGranularity::Month => {
            "(date_trunc('month', local_date::timestamp) AT TIME ZONE $2)::timestamptz"
        }
        BucketGranularity::Quarter => {
            "(date_trunc('quarter', local_date::timestamp) AT TIME ZONE $2)::timestamptz"
        }
    };
    let select = if with_channel {
        format!("SELECT channel_id, {bucket} AS bucket, COALESCE(SUM(total), 0)::bigint AS total")
    } else {
        format!("SELECT {bucket} AS bucket, COALESCE(SUM(total), 0)::bigint AS total")
    };
    let group_by = if with_channel {
        "channel_id, bucket"
    } else {
        "bucket"
    };
    format!(
        "{select} \
         FROM measurement_daily \
         WHERE channel_id = ANY($1::uuid[]) \
           AND local_date >= ($3::timestamptz AT TIME ZONE $2)::date \
           AND local_date <= ($4::timestamptz AT TIME ZONE $2)::date \
           AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
         GROUP BY {group_by} \
         ORDER BY {group_by}"
    )
}

impl MeasurementRepository for PostgresMeasurementRepository {
    #[cfg(test)]
    fn save(&self, measurement: Measurement) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        client
            .execute(
                "INSERT INTO measurements (value, channel_id, timestamp, resolution_seconds, interval_end) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (channel_id, timestamp, resolution_seconds) DO NOTHING",
                &[
                    &measurement.value.0,
                    &measurement.channel_id.0,
                    &measurement.timestamp.0,
                    &measurement.resolution_seconds.0,
                    &measurement.interval_end,
                ],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(())
    }

    fn save_batch(&self, measurements: Vec<Measurement>) -> Result<u64, DomainError> {
        if measurements.is_empty() {
            return Ok(0);
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut transaction = client
            .transaction()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Import batch writes are maintenance work: do not let the request
        // timeout cancel them (see plan 172).
        exempt_transaction_from_statement_timeout(&mut transaction)?;

        // Multi-row INSERT statements instead of one round trip per measurement,
        // written in bounded chunks so a single statement (and its per-row
        // overlap-guard trigger lookups plus index writes) keeps a predictable
        // runtime. The 65 535 parameter cap allows ~16 383 rows per statement, so
        // the chunk size stays well inside it.
        let mut inserted = 0u64;
        for chunk in measurements.chunks(MEASUREMENT_INSERT_CHUNK_ROWS) {
            let placeholders: Vec<String> = chunk
                .iter()
                .enumerate()
                .map(|(index, _)| {
                    let base = index * 5;
                    format!(
                        "(${}, ${}, ${}, ${}, ${})",
                        base + 1,
                        base + 2,
                        base + 3,
                        base + 4,
                        base + 5
                    )
                })
                .collect();
            let query = format!(
                "INSERT INTO measurements (value, channel_id, timestamp, resolution_seconds, interval_end) \
                 VALUES {} ON CONFLICT (channel_id, timestamp, resolution_seconds) DO NOTHING",
                placeholders.join(", ")
            );

            let mut params: Vec<&(dyn ToSql + Sync)> = Vec::with_capacity(chunk.len() * 5);
            for measurement in chunk {
                params.push(&measurement.value.0);
                params.push(&measurement.channel_id.0);
                params.push(&measurement.timestamp.0);
                params.push(&measurement.resolution_seconds.0);
                params.push(&measurement.interval_end);
            }

            inserted += transaction
                .execute(&query, &params)
                .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        }

        transaction
            .commit()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(inserted)
    }

    fn find_by_id(&self, id: value_objects::Id) -> Result<Measurement, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let row = client
            .query_opt(
                "SELECT id, value, channel_id, timestamp, resolution_seconds, interval_end \
                 FROM measurements WHERE id = $1",
                &[&id.0],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?
            .ok_or(DomainError::MeasurementNotFound(id.0))?;

        Ok(Measurement {
            id: value_objects::Id(row.get(0)),
            value: value_objects::Value(row.get(1)),
            channel_id: value_objects::ChannelId(row.get(2)),
            timestamp: value_objects::Timestamp(row.get(3)),
            resolution_seconds: value_objects::ResolutionSeconds(row.get(4)),
            interval_end: row.get(5),
        })
    }

    #[cfg(test)]
    fn find_by_channel_id(
        &self,
        channel_id: value_objects::ChannelId,
    ) -> Result<Vec<Measurement>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let rows = client
            .query(
                "SELECT id, value, channel_id, timestamp, resolution_seconds, interval_end \
                 FROM measurements WHERE channel_id = $1 ORDER BY timestamp DESC",
                &[&channel_id.0],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut measurements = Vec::with_capacity(rows.len());
        for row in rows {
            measurements.push(Measurement {
                id: value_objects::Id(row.get(0)),
                value: value_objects::Value(row.get(1)),
                channel_id: value_objects::ChannelId(row.get(2)),
                timestamp: value_objects::Timestamp(row.get(3)),
                resolution_seconds: value_objects::ResolutionSeconds(row.get(4)),
                interval_end: row.get(5),
            });
        }
        Ok(measurements)
    }

    fn find_page(
        &self,
        channel_id: Option<value_objects::ChannelId>,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Measurement>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let limit = limit as i64;
        let offset = offset as i64;
        let rows = match channel_id {
            Some(channel_id) => client
                .query(
                    "SELECT id, value, channel_id, timestamp, resolution_seconds, interval_end \
                     FROM measurements WHERE channel_id = $1 ORDER BY timestamp DESC LIMIT $2 OFFSET $3",
                    &[&channel_id.0, &limit, &offset],
                )
                .map_err(|error| DomainError::Database(super::db_error(&error)))?,
            None => client
                .query(
                    "SELECT id, value, channel_id, timestamp, resolution_seconds, interval_end \
                     FROM measurements ORDER BY timestamp DESC LIMIT $1 OFFSET $2",
                    &[&limit, &offset],
                )
                .map_err(|error| DomainError::Database(super::db_error(&error)))?,
        };
        let mut measurements = Vec::with_capacity(rows.len());
        for row in rows {
            measurements.push(Measurement {
                id: value_objects::Id(row.get(0)),
                value: value_objects::Value(row.get(1)),
                channel_id: value_objects::ChannelId(row.get(2)),
                timestamp: value_objects::Timestamp(row.get(3)),
                resolution_seconds: value_objects::ResolutionSeconds(row.get(4)),
                interval_end: row.get(5),
            });
        }
        Ok(measurements)
    }

    #[cfg(test)]
    fn sum(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<i64, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let row = client
            .query_one(
                "SELECT COALESCE(SUM(value), 0)::bigint FROM measurements \
                 WHERE timestamp >= $1 AND timestamp <= $2 AND channel_id = ANY($3::uuid[]) \
                   AND ($4::bigint IS NULL OR resolution_seconds = $4::bigint)",
                &[&from, &to, &channel_uuids, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(row.get::<_, i64>(0))
    }

    #[cfg(test)]
    fn sum_buckets(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        granularity: BucketGranularity,
        origin: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<TimeBucket>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let buckets: Vec<TimeBucket> = match self.effective_bucket_source(granularity)? {
            BucketSource::Daily => {
                let query = daily_buckets_sql(granularity, false);
                client
                    .query(
                        &query,
                        &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
                    )
                    .map_err(|error| DomainError::Database(super::db_error(&error)))?
                    .into_iter()
                    .map(|row| TimeBucket {
                        start: row.get(0),
                        total: row.get(1),
                    })
                    .collect()
            }
            BucketSource::Raw => {
                let query = buckets_sql(granularity, false);
                // Fixed buckets need the interval seconds (`$2`) and the origin
                // (`$4`); calendar buckets group with `date_trunc` and take the
                // timezone as `$2` instead. This branch also serves the rollup
                // cold-start path, where calendar granularities read raw. The
                // server infers the seconds parameter as `double precision` from
                // `make_interval(secs => ...)`, so send an f64 (not i64) to match
                // the binary wire type.
                let seconds_f64: Option<f64> = match granularity {
                    BucketGranularity::Fixed { seconds } => Some(seconds as f64),
                    _ => None,
                };
                let params: Vec<&(dyn ToSql + Sync)> = match &seconds_f64 {
                    Some(seconds) => vec![
                        &channel_uuids,
                        seconds,
                        &timezone,
                        &origin,
                        &from,
                        &to,
                        &resolution_seconds,
                    ],
                    None => vec![&channel_uuids, &timezone, &from, &to, &resolution_seconds],
                };
                client
                    .query(&query, &params)
                    .map_err(|error| DomainError::Database(super::db_error(&error)))?
                    .into_iter()
                    .map(|row| TimeBucket {
                        start: row.get(0),
                        total: row.get(1),
                    })
                    .collect()
            }
        };
        Ok(buckets)
    }

    fn sum_buckets_by_channel(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        granularity: BucketGranularity,
        origin: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelBucket>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let buckets: Vec<ChannelBucket> = match self.effective_bucket_source(granularity)? {
            BucketSource::Daily => {
                let query = daily_buckets_sql(granularity, true);
                client
                    .query(
                        &query,
                        &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
                    )
                    .map_err(|error| DomainError::Database(super::db_error(&error)))?
                    .into_iter()
                    .map(|row| ChannelBucket {
                        channel_id: row.get(0),
                        start: row.get(1),
                        total: row.get(2),
                    })
                    .collect()
            }
            BucketSource::Raw => {
                let query = buckets_sql(granularity, true);
                // See the ungrouped variant: fixed buckets bind seconds/origin,
                // calendar buckets bind the timezone, and this branch also serves
                // the rollup cold-start path for calendar granularities.
                let seconds_f64: Option<f64> = match granularity {
                    BucketGranularity::Fixed { seconds } => Some(seconds as f64),
                    _ => None,
                };
                let params: Vec<&(dyn ToSql + Sync)> = match &seconds_f64 {
                    Some(seconds) => vec![
                        &channel_uuids,
                        seconds,
                        &timezone,
                        &origin,
                        &from,
                        &to,
                        &resolution_seconds,
                    ],
                    None => vec![&channel_uuids, &timezone, &from, &to, &resolution_seconds],
                };
                client
                    .query(&query, &params)
                    .map_err(|error| DomainError::Database(super::db_error(&error)))?
                    .into_iter()
                    .map(|row| ChannelBucket {
                        channel_id: row.get(0),
                        start: row.get(1),
                        total: row.get(2),
                    })
                    .collect()
            }
        };
        Ok(buckets)
    }

    #[cfg(test)]
    fn sum_weekdays(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<WeekdayTotal>, DomainError> {
        if !self.is_rollups_ready()? {
            return self.sum_weekdays_raw(from, to, timezone, channel_ids, resolution_seconds);
        }
        // The daily rollup is keyed by the channel's station-local date, so
        // `EXTRACT(ISODOW FROM local_date)` is exactly the local weekday and the
        // sum over the whole local days in range needs only 365 rows per channel
        // per year (the caller only uses this for daily-or-coarser windows).
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT EXTRACT(ISODOW FROM local_date)::int AS weekday, \
                       COALESCE(SUM(total), 0)::bigint AS total \
                 FROM measurement_daily \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND local_date >= ($3::timestamptz AT TIME ZONE $2)::date \
                   AND local_date <= ($4::timestamptz AT TIME ZONE $2)::date \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY weekday \
                 ORDER BY weekday",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut weekdays = Vec::with_capacity(rows.len());
        for row in rows {
            weekdays.push(WeekdayTotal {
                weekday: row.get::<_, i32>(0) as u8,
                total: row.get(1),
                // See the raw path: the parity test compares totals only.
                days: 0,
            });
        }
        Ok(weekdays)
    }

    fn sum_weekdays_by_channel(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelWeekdayTotal>, DomainError> {
        if !self.is_rollups_ready()? {
            return self.sum_weekdays_by_channel_raw(
                from,
                to,
                timezone,
                channel_ids,
                resolution_seconds,
            );
        }
        // See `sum_weekdays`: the per-channel weekday radar also reads the daily
        // rollup (used for the wide-bucket summary/detail nerd stats, i.e. a whole
        // year of weekly bars without scanning the year's raw measurements).
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT channel_id, \
                       EXTRACT(ISODOW FROM local_date)::int AS weekday, \
                       COALESCE(SUM(total), 0)::bigint AS total \
                 FROM measurement_daily \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND local_date >= ($3::timestamptz AT TIME ZONE $2)::date \
                   AND local_date <= ($4::timestamptz AT TIME ZONE $2)::date \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY channel_id, weekday \
                 ORDER BY channel_id, weekday",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut weekdays = Vec::with_capacity(rows.len());
        for row in rows {
            weekdays.push(ChannelWeekdayTotal {
                channel_id: row.get(0),
                weekday: row.get::<_, i32>(1) as u8,
                total: row.get(2),
            });
        }
        Ok(weekdays)
    }

    fn sum_hours(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<HourTotal>, DomainError> {
        if !self.is_rollups_ready()? {
            return self.sum_hours_raw(from, to, timezone, channel_ids, resolution_seconds);
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT local_hour::int AS hour, \
                       COALESCE(SUM(total), 0)::bigint AS total \
                 FROM measurement_hourly \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND local_date >= ($3::timestamptz AT TIME ZONE $2)::date \
                   AND local_date <= ($4::timestamptz AT TIME ZONE $2)::date \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY hour \
                 ORDER BY hour",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut hours = Vec::with_capacity(rows.len());
        for row in rows {
            hours.push(HourTotal {
                hour: row.get::<_, i32>(0) as u8,
                total: row.get(1),
            });
        }
        Ok(hours)
    }

    fn sum_hours_by_channel(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelHourTotal>, DomainError> {
        if !self.is_rollups_ready()? {
            return self.sum_hours_by_channel_raw(
                from,
                to,
                timezone,
                channel_ids,
                resolution_seconds,
            );
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT channel_id, \
                       local_hour::int AS hour, \
                       COALESCE(SUM(total), 0)::bigint AS total \
                 FROM measurement_hourly \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND local_date >= ($3::timestamptz AT TIME ZONE $2)::date \
                   AND local_date <= ($4::timestamptz AT TIME ZONE $2)::date \
                   AND ($5::bigint IS NULL OR resolution_seconds = $5::bigint) \
                 GROUP BY channel_id, hour \
                 ORDER BY channel_id, hour",
                &[&channel_uuids, &timezone, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut hours = Vec::with_capacity(rows.len());
        for row in rows {
            hours.push(ChannelHourTotal {
                channel_id: row.get(0),
                hour: row.get::<_, i32>(1) as u8,
                total: row.get(2),
            });
        }
        Ok(hours)
    }

    fn sum_by_channel(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelTotal>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT channel_id, COALESCE(SUM(value), 0)::bigint AS total \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) AND timestamp >= $2 AND timestamp <= $3 \
                   AND ($4::bigint IS NULL OR resolution_seconds = $4::bigint) \
                 GROUP BY channel_id \
                 ORDER BY channel_id",
                &[&channel_uuids, &from, &to, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut totals = Vec::with_capacity(rows.len());
        for row in rows {
            totals.push(ChannelTotal {
                channel_id: row.get(0),
                total: row.get(1),
            });
        }
        Ok(totals)
    }

    fn sum_by_month(
        &self,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<MonthTotal>, DomainError> {
        if !self.is_rollups_ready()? {
            return self.sum_months_raw(timezone, channel_ids, resolution_seconds);
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT EXTRACT(YEAR FROM local_date)::int AS year, \
                       EXTRACT(MONTH FROM local_date)::int AS month, \
                       COALESCE(SUM(total), 0)::bigint AS total \
                 FROM measurement_daily \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND ($2::bigint IS NULL OR resolution_seconds = $2::bigint) \
                 GROUP BY year, month \
                 ORDER BY year, month",
                &[&channel_uuids, &resolution_seconds],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut months = Vec::with_capacity(rows.len());
        for row in rows {
            months.push(MonthTotal {
                year: row.get(0),
                month: row.get::<_, i32>(1) as u8,
                total: row.get(2),
            });
        }
        Ok(months)
    }

    fn has_measurements_in_windows(
        &self,
        data_source_id: crate::core::domain::counting_stations::counting_station::value_objects::DataSourceId,
        windows: &[(chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)],
    ) -> Result<Vec<bool>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut present = Vec::with_capacity(windows.len());
        for (from, to) in windows {
            // Source-scoped existence probe: drive s -> c -> m over the per-channel
            // index and let `EXISTS` stop at the first hit, so a whole calendar
            // month costs an index seek instead of a full scan.
            let row = client
                .query_one(
                    "SELECT EXISTS ( \
                         SELECT 1 \
                         FROM measurements m \
                         JOIN channels c ON m.channel_id = c.id \
                         JOIN counting_stations s ON c.counting_station_id = s.id \
                         WHERE s.data_source_id = $1 \
                           AND m.timestamp >= $2 AND m.timestamp < $3 \
                     )",
                    &[&data_source_id.0, from, to],
                )
                .map_err(|error| DomainError::Database(super::db_error(&error)))?;
            present.push(row.get(0));
        }
        Ok(present)
    }

    fn latest_by_channel(
        &self,
        channel_ids: &[value_objects::ChannelId],
    ) -> Result<Vec<ChannelLatest>, DomainError> {
        if channel_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT DISTINCT ON (channel_id) channel_id, timestamp \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) \
                 ORDER BY channel_id, timestamp DESC",
                &[&channel_uuids],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut latest = Vec::with_capacity(rows.len());
        for row in rows {
            latest.push(ChannelLatest {
                channel_id: row.get(0),
                timestamp: row.get(1),
            });
        }
        Ok(latest)
    }

    fn earliest_by_channel(
        &self,
        channel_ids: &[value_objects::ChannelId],
    ) -> Result<Vec<ChannelFirst>, DomainError> {
        if channel_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT DISTINCT ON (channel_id) channel_id, timestamp \
                 FROM measurements \
                 WHERE channel_id = ANY($1::uuid[]) \
                 ORDER BY channel_id, timestamp ASC",
                &[&channel_uuids],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut earliest = Vec::with_capacity(rows.len());
        for row in rows {
            earliest.push(ChannelFirst {
                channel_id: row.get(0),
                timestamp: row.get(1),
            });
        }
        Ok(earliest)
    }

    #[cfg(test)]
    fn sum_daily(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<i64, DomainError> {
        if !self.is_rollups_ready()? {
            return self.sum(from, to, channel_ids, resolution_seconds);
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let row = client
            .query_one(
                "SELECT COALESCE(SUM(total), 0)::bigint \
                 FROM measurement_daily \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND local_date >= ($4::timestamptz AT TIME ZONE $2)::date \
                   AND local_date <= ($5::timestamptz AT TIME ZONE $2)::date \
                   AND ($3::bigint IS NULL OR resolution_seconds = $3::bigint)",
                &[&channel_uuids, &timezone, &resolution_seconds, &from, &to],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(row.get::<_, i64>(0))
    }

    fn sum_daily_by_channel(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
        timezone: &str,
        channel_ids: &[value_objects::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelTotal>, DomainError> {
        if !self.is_rollups_ready()? {
            return self.sum_by_channel(from, to, channel_ids, resolution_seconds);
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT channel_id, COALESCE(SUM(total), 0)::bigint AS total \
                 FROM measurement_daily \
                 WHERE channel_id = ANY($1::uuid[]) \
                   AND local_date >= ($4::timestamptz AT TIME ZONE $2)::date \
                   AND local_date <= ($5::timestamptz AT TIME ZONE $2)::date \
                   AND ($3::bigint IS NULL OR resolution_seconds = $3::bigint) \
                 GROUP BY channel_id \
                 ORDER BY channel_id",
                &[&channel_uuids, &timezone, &resolution_seconds, &from, &to],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut totals = Vec::with_capacity(rows.len());
        for row in rows {
            totals.push(ChannelTotal {
                channel_id: row.get(0),
                total: row.get(1),
            });
        }
        Ok(totals)
    }

    fn channel_bounds(
        &self,
        channel_ids: &[value_objects::ChannelId],
    ) -> Result<Vec<ChannelBounds>, DomainError> {
        if channel_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let channel_uuids: Vec<Uuid> = channel_ids.iter().map(|id| id.0).collect();
        let rows = client
            .query(
                "SELECT channel_id, first_timestamp, last_timestamp, resolution_seconds \
                 FROM measurement_channel_bounds \
                 WHERE channel_id = ANY($1::uuid[])",
                &[&channel_uuids],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut bounds: Vec<ChannelBounds> = rows
            .into_iter()
            .map(|row| ChannelBounds {
                channel_id: row.get(0),
                first: row.get(1),
                last: row.get(2),
                resolution_seconds: row.get(3),
            })
            .collect();
        // Cold start: a channel the backfill has not reached yet has no row. Fall
        // back to the raw earliest/latest for just those channels, so the
        // new-station filter and the import staleness check stay correct while the
        // bounds are still being built. A channel that already has a row keeps the
        // exact stored bounds.
        let covered: std::collections::HashSet<Uuid> =
            bounds.iter().map(|bound| bound.channel_id).collect();
        let missing: Vec<value_objects::ChannelId> = channel_ids
            .iter()
            .filter(|id| !covered.contains(&id.0))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let mut firsts: std::collections::HashMap<Uuid, chrono::DateTime<chrono::Utc>> = self
                .earliest_by_channel(&missing)?
                .into_iter()
                .map(|row| (row.channel_id, row.timestamp))
                .collect();
            for row in self.latest_by_channel(&missing)? {
                // A channel with a latest timestamp always has an earliest, so the
                // fallback only matters for a transiently inconsistent read.
                let first = firsts.remove(&row.channel_id).unwrap_or(row.timestamp);
                bounds.push(ChannelBounds {
                    channel_id: row.channel_id,
                    first,
                    last: row.timestamp,
                    // The raw fallback cannot report the pre-aggregated width
                    // without scanning the channel's history, so it stays
                    // unknown (no clamping) until the rollup job fills the row.
                    resolution_seconds: None,
                });
            }
        }
        Ok(bounds)
    }

    fn rollups_ready(&self) -> Result<bool, DomainError> {
        self.is_rollups_ready()
    }

    fn mark_rollups_ready(&self) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        client
            .execute(
                "UPDATE measurement_rollup_state SET backfilled = TRUE WHERE id = 1",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Write through: the process that completed the backfill must switch to the
        // rollups now, not after the next expiry.
        self.readiness.store(Instant::now(), true);
        Ok(())
    }

    fn measurement_bounds(&self) -> Result<Option<MeasurementBounds>, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Prefer the per-channel bounds aggregate once it is populated, so the
        // job's own range discovery is cheap after the first backfill. An empty
        // table falls through to the one-off raw MIN/MAX scan.
        let cached = client
            .query_one(
                "SELECT MIN(first_timestamp), MAX(last_timestamp) FROM measurement_channel_bounds",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let cached_first: Option<chrono::DateTime<chrono::Utc>> = cached.get(0);
        let cached_last: Option<chrono::DateTime<chrono::Utc>> = cached.get(1);
        if let Some(bounds) = cached_first.zip(cached_last) {
            return Ok(Some(bounds));
        }
        let row = client
            .query_one(
                "SELECT MIN(timestamp), MAX(timestamp) FROM measurements",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let first: Option<chrono::DateTime<chrono::Utc>> = row.get(0);
        let last: Option<chrono::DateTime<chrono::Utc>> = row.get(1);
        Ok(first.zip(last))
    }

    fn refresh_rollups(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        to: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut transaction = client
            .transaction()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Rollup rebuilds scan a whole measurement range; they must not be cut
        // off by the request timeout (see plan 172). This also covers the wait
        // for a competing refresh below: waiting for the lock is expected, not a
        // failure.
        exempt_transaction_from_statement_timeout(&mut transaction)?;

        // Serialize with any other rollup refresh (the scheduled backfill vs. the
        // post-import hook, or another instance) so their upserts cannot deadlock
        // on row locks. The xact-scoped lock is released on commit/rollback.
        transaction
            .execute(
                "SELECT pg_advisory_xact_lock($1)",
                &[&ROLLUP_REFRESH_LOCK_KEY],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;

        // Expand the requested range so every station-local calendar day that
        // overlaps `[from, to)` is covered regardless of the station timezone
        // (UTC offsets range from -12 to +14 hours). The whole refresh then
        // rebuilds complete local days, so a mid-day range boundary can never
        // leave a partially re-aggregated day behind.
        let margin = chrono::Duration::hours(ROLLUP_REFRESH_MARGIN_HOURS);
        let expanded_from = from - margin;
        let expanded_to = to + margin;

        // Upsert the hourly buckets for every strictly-interior local day from the
        // raw rows. `ON CONFLICT DO UPDATE` overwrites an existing bucket with the
        // complete recomputed day total, so no delete (and no scan of the rollup
        // tables) is needed, and a partially covered boundary day stays untouched
        // because it is filtered out. The raw scan is bounded by the timestamp
        // index.
        transaction
            .execute(
                "INSERT INTO measurement_hourly \
                     (channel_id, resolution_seconds, local_date, local_hour, total) \
                 SELECT channel_id, resolution_seconds, local_date, local_hour, \
                        SUM(value)::bigint AS total \
                 FROM ( \
                     SELECT m.channel_id, m.resolution_seconds, m.value, \
                            (m.timestamp AT TIME ZONE s.timezone)::date AS local_date, \
                            EXTRACT(HOUR FROM (m.timestamp AT TIME ZONE s.timezone))::smallint AS local_hour \
                     FROM measurements m \
                     JOIN channels c ON c.id = m.channel_id \
                     JOIN counting_stations s ON s.id = c.counting_station_id \
                     WHERE m.timestamp >= $1 AND m.timestamp < $2 \
                       AND (m.timestamp AT TIME ZONE s.timezone)::date > ($1::timestamptz AT TIME ZONE s.timezone)::date \
                       AND (m.timestamp AT TIME ZONE s.timezone)::date < ($2::timestamptz AT TIME ZONE s.timezone)::date \
                 ) raw \
                 GROUP BY channel_id, resolution_seconds, local_date, local_hour \
                 ON CONFLICT (channel_id, resolution_seconds, local_date, local_hour) \
                 DO UPDATE SET total = EXCLUDED.total",
                &[&expanded_from, &expanded_to],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;

        // Upsert the daily buckets from the raw rows with the same filter.
        transaction
            .execute(
                "INSERT INTO measurement_daily \
                     (channel_id, resolution_seconds, local_date, total) \
                 SELECT channel_id, resolution_seconds, local_date, \
                        SUM(value)::bigint AS total \
                 FROM ( \
                     SELECT m.channel_id, m.resolution_seconds, m.value, \
                            (m.timestamp AT TIME ZONE s.timezone)::date AS local_date \
                     FROM measurements m \
                     JOIN channels c ON c.id = m.channel_id \
                     JOIN counting_stations s ON s.id = c.counting_station_id \
                     WHERE m.timestamp >= $1 AND m.timestamp < $2 \
                       AND (m.timestamp AT TIME ZONE s.timezone)::date > ($1::timestamptz AT TIME ZONE s.timezone)::date \
                       AND (m.timestamp AT TIME ZONE s.timezone)::date < ($2::timestamptz AT TIME ZONE s.timezone)::date \
                 ) raw \
                 GROUP BY channel_id, resolution_seconds, local_date \
                 ON CONFLICT (channel_id, resolution_seconds, local_date) \
                 DO UPDATE SET total = EXCLUDED.total",
                &[&expanded_from, &expanded_to],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;

        // Maintain the per-channel bounds aggregate behind the new-station filter.
        // This covers the whole expanded range (no interior-local-day filter), so
        // the global extremes are never clipped; `LEAST`/`GREATEST` merge a chunk
        // into the stored bounds, so the union over a full backfill is exact and an
        // incremental refresh only ever widens them. `resolution_seconds` stores
        // the channel's coarsest native bucket width (the daily-only sources must
        // not be labelled hourly); `GREATEST` ignores NULLs, so a merge also
        // upgrades a row still missing its width.
        //
        // A pure upsert: the one-time fill of widths that predate the column is
        // the rollup job's backfill phase (`fill_resolution_widths`), never part
        // of this steady-state statement.
        transaction
            .execute(
                "INSERT INTO measurement_channel_bounds \
                     (channel_id, first_timestamp, last_timestamp, resolution_seconds) \
                 SELECT channel_id, MIN(timestamp), MAX(timestamp), MAX(resolution_seconds) \
                 FROM measurements \
                 WHERE timestamp >= $1 AND timestamp < $2 \
                 GROUP BY channel_id \
                 ON CONFLICT (channel_id) DO UPDATE \
                 SET first_timestamp = LEAST(measurement_channel_bounds.first_timestamp, EXCLUDED.first_timestamp), \
                     last_timestamp = GREATEST(measurement_channel_bounds.last_timestamp, EXCLUDED.last_timestamp), \
                     resolution_seconds = GREATEST(measurement_channel_bounds.resolution_seconds, EXCLUDED.resolution_seconds)",
                &[&expanded_from, &expanded_to],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;

        transaction
            .commit()
            .map_err(|error| DomainError::Database(super::db_error(&error)))
    }

    fn resolution_widths_filled(&self) -> Result<bool, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Deliberately uncached: the flag is read once per scheduler tick, and a
        // cached `true` would hide an operator's re-arm until the next restart.
        let row = client
            .query_opt(
                "SELECT resolution_widths_filled FROM measurement_rollup_state WHERE id = 1",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(row.is_some_and(|row| row.get::<_, bool>(0)))
    }

    fn fill_resolution_widths(&self) -> Result<u64, DomainError> {
        let mut client = self
            .pool
            .get()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        let mut transaction = client
            .transaction()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // The fill scans a whole rollup table; like a rebuild it must not be cut
        // off by the request-scoped statement timeout, and it serializes with any
        // refresh through the same xact lock.
        exempt_transaction_from_statement_timeout(&mut transaction)?;
        transaction
            .execute(
                "SELECT pg_advisory_xact_lock($1)",
                &[&ROLLUP_REFRESH_LOCK_KEY],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Only rows whose width is still unknown are touched, so a re-armed fill
        // (a rebuild) is safe and re-runnable.
        let filled = transaction
            .execute(
                "UPDATE measurement_channel_bounds b \
                 SET resolution_seconds = daily.resolution_seconds \
                 FROM (SELECT channel_id, MAX(resolution_seconds) AS resolution_seconds \
                       FROM measurement_daily GROUP BY channel_id) daily \
                 WHERE b.channel_id = daily.channel_id AND b.resolution_seconds IS NULL",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        // Same transaction as the fill: a killed run must never record a fill it
        // did not finish.
        transaction
            .execute(
                "UPDATE measurement_rollup_state SET resolution_widths_filled = TRUE WHERE id = 1",
                &[],
            )
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        transaction
            .commit()
            .map_err(|error| DomainError::Database(super::db_error(&error)))?;
        Ok(filled)
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use chrono::{TimeZone, Utc};
    use postgres::{Config as PostgresConfig, NoTls};
    use testcontainers::Container;
    use testcontainers::ImageExt;
    use testcontainers::runners::SyncRunner;
    use testcontainers_modules::postgres::Postgres;
    use uuid::Uuid;

    use super::PostgresMeasurementRepository;
    use crate::adapter::driven::postgres::create_pool;
    use crate::adapter::driven::postgres::pool::PgPool;
    use crate::core::domain::configuration::configuration::value_objects::DatabaseConfiguration;
    use crate::core::domain::measurements::measurement::{Measurement, value_objects};
    use crate::core::domain::measurements::repository_port::{
        BucketGranularity, MeasurementRepository,
    };

    #[test]
    fn persists_and_reads_measurements_in_postgres() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(200);
        let data_source_id = Uuid::from_u128(210);
        let setup_channel_id = channel_id().0;
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id) VALUES ($1, $2, $3, $4)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[
                    &setup_channel_id,
                    &station_id,
                    &"Test channel",
                    &"Test channel description",
                ],
            )
            .unwrap();

        let first_measurement = measurement(1, 42);
        repository.save(first_measurement).unwrap();
        let inserted = repository.save_batch(vec![measurement(2, 84)]).unwrap();
        assert_eq!(inserted, 1, "the batch must report one inserted row");

        // Re-inserting the same rows is idempotent: nothing new is added.
        let reinserted = repository.save_batch(vec![measurement(2, 84)]).unwrap();
        assert_eq!(
            reinserted, 0,
            "a duplicate batch must report zero inserted rows"
        );

        // The database generated the id, so read it back instead of assuming the
        // value the fixture carried.
        let measurement_id = repository
            .find_by_channel_id(channel_id())
            .unwrap()
            .into_iter()
            .find(|measurement| measurement.value.0 == 42)
            .expect("the saved measurement must be readable")
            .id;
        let stored = repository.find_by_id(measurement_id).unwrap();

        assert_eq!(stored.id.0, measurement_id.0);
        assert_eq!(stored.value.0, 42);
        assert_eq!(stored.channel_id.0, channel_id().0);
        assert_eq!(stored.timestamp.0, timestamp(1));

        // Pagination is newest-first with offset/limit.
        let page = repository.find_page(None, 0, 10).unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].value.0, 84);
        assert_eq!(page[0].timestamp.0, timestamp(2));
        assert_eq!(page[1].value.0, 42);

        let first_page = repository.find_page(None, 0, 1).unwrap();
        assert_eq!(first_page.len(), 1);
        assert_eq!(first_page[0].value.0, 84);
        let second_page = repository.find_page(None, 1, 1).unwrap();
        assert_eq!(second_page.len(), 1);
        assert_eq!(second_page[0].value.0, 42);

        let channel_page = repository.find_page(Some(channel_id()), 0, 10).unwrap();
        assert_eq!(channel_page.len(), 2);
    }

    #[test]
    fn save_batch_persists_all_rows_in_bounded_statements() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(300);
        let data_source_id = Uuid::from_u128(310);
        let setup_channel_id = channel_id().0;
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id) VALUES ($1, $2, $3, $4)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[
                    &setup_channel_id,
                    &station_id,
                    &"Test channel",
                    &"Test channel description",
                ],
            )
            .unwrap();

        let batch = (10..30).map(|i| measurement(i, i)).collect();
        repository.save_batch(batch).unwrap();

        let stored = repository.find_by_channel_id(channel_id()).unwrap();
        assert_eq!(stored.len(), 20);
        // An empty batch is a no-op, not an error.
        repository.save_batch(Vec::new()).unwrap();
        assert_eq!(
            repository.find_by_channel_id(channel_id()).unwrap().len(),
            20
        );

        // A batch larger than one INSERT statement is written completely: the
        // write is chunked inside a single transaction (see plan 172).
        let overflow = super::MEASUREMENT_INSERT_CHUNK_ROWS + 3;
        let big_batch = (100i64..(100 + overflow as i64))
            .map(|i| measurement(i, i))
            .collect();
        let inserted = repository.save_batch(big_batch).unwrap();
        assert_eq!(
            inserted as usize, overflow,
            "every row of an over-sized batch must be inserted"
        );
        assert_eq!(
            repository.find_by_channel_id(channel_id()).unwrap().len(),
            20 + overflow
        );

        // The maintenance transaction lifts the request-scoped statement_timeout
        // so a slow batch cannot be cancelled (plan 172); `SET LOCAL` keeps the
        // guard for request queries on the same pooled connection.
        let mut client = repository.pool.get().unwrap();
        client
            .batch_execute("SET statement_timeout = 1000")
            .unwrap();
        let mut transaction = client.transaction().unwrap();
        super::exempt_transaction_from_statement_timeout(&mut transaction).unwrap();
        let timeout: String = transaction
            .query_one("SELECT current_setting('statement_timeout')", &[])
            .unwrap()
            .get(0);
        assert_eq!(timeout, "0");
        transaction.rollback().unwrap();
    }

    #[test]
    fn save_batch_is_idempotent_on_the_natural_key() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(400);
        let data_source_id = Uuid::from_u128(410);
        let setup_channel_id = channel_id().0;
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id) VALUES ($1, $2, $3, $4)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[
                    &setup_channel_id,
                    &station_id,
                    &"Test channel",
                    &"Test channel description",
                ],
            )
            .unwrap();

        // A partially re-run import must never duplicate (channel_id, timestamp).
        let original = measurement(401, 10);
        repository.save(original.clone()).unwrap();
        // The database generated the id; the duplicate writes below must not
        // replace the row that owns it.
        let first_stored_id = repository.find_by_channel_id(channel_id()).unwrap()[0].id.0;

        let duplicate = Measurement {
            id: value_objects::Id(0),
            ..original.clone()
        };
        repository.save(duplicate.clone()).unwrap();
        repository
            .save_batch(vec![original.clone(), duplicate])
            .unwrap();

        let stored = repository.find_by_channel_id(channel_id()).unwrap();
        assert_eq!(stored.len(), 1, "the natural key must collapse duplicates");
        assert_eq!(stored[0].id.0, first_stored_id, "the first write wins");
        assert_eq!(stored[0].value.0, 10);
    }

    #[test]
    fn sum_sums_values_between_from_and_to_for_one_or_all_channels() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(500);
        let data_source_id = Uuid::from_u128(510);
        let setup_channel_id = channel_id().0;
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id) VALUES ($1, $2, $3, $4)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[
                    &setup_channel_id,
                    &station_id,
                    &"Test channel",
                    &"Test channel description",
                ],
            )
            .unwrap();

        let now = Utc::now();
        repository
            .save(Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(5),
                channel_id: channel_id(),
                timestamp: value_objects::Timestamp(now - chrono::Duration::hours(2)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            })
            .unwrap();
        repository
            .save(Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(100),
                channel_id: channel_id(),
                timestamp: value_objects::Timestamp(now - chrono::Duration::hours(48)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            })
            .unwrap();
        repository
            .save(Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(3),
                channel_id: channel_id(),
                timestamp: value_objects::Timestamp(now - chrono::Duration::hours(1)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            })
            .unwrap();

        let from = now - chrono::Duration::hours(24);
        let to = now;

        let ids = [channel_id()];
        let per_channel = repository.sum(from, to, &ids, None).unwrap();
        assert_eq!(
            per_channel, 8,
            "only the 2h and 1h measurements count; the 48h one is excluded"
        );

        let all_channels = repository.sum(from, to, &ids, None).unwrap();
        assert_eq!(all_channels, 8, "the single sample channel is the only one");

        let narrowed = repository
            .sum(now - chrono::Duration::minutes(90), to, &ids, None)
            .unwrap();
        assert_eq!(
            narrowed, 3,
            "the 2h-ago measurement is outside the narrowed window"
        );
    }

    #[test]
    fn bucketed_reads_align_to_timezone_and_group_by_channel() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        // `date_bin` with a naive `timestamp` overload exists since PostgreSQL
        // 16 (matching the production compose image), so pin the test image.
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .with_tag("16-alpine")
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(700);
        let data_source_id = Uuid::from_u128(710);
        let channel_a = Uuid::from_u128(100);
        let channel_b = Uuid::from_u128(200);
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id, timezone) \
                 VALUES ($1, $2, $3, $4, $5)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                    &"Europe/Berlin",
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4), ($5, $6, $7, $8)",
                &[&channel_a, &station_id, &"A", &"channel a", &channel_b, &station_id, &"B", &"channel b"],
            )
            .unwrap();

        let at = |y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32| {
            Utc.with_ymd_and_hms(y, mo, d, h, mi, s).single().unwrap()
        };
        let measurements = vec![
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(10),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2024, 1, 10, 12, 0, 0)),
                // 1-minute buckets keep these minute-spaced fixtures non-overlapping
                // (the overlap guard rejects same-resolution rows whose intervals
                // intersect, so hourly fixtures one minute apart are invalid).
                resolution_seconds: value_objects::ResolutionSeconds(60),
                interval_end: None,
            },
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(20),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2024, 1, 10, 12, 4, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(60),
                interval_end: None,
            },
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(5),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2024, 1, 10, 12, 5, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(60),
                interval_end: None,
            },
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(7),
                channel_id: value_objects::ChannelId(channel_b),
                timestamp: value_objects::Timestamp(at(2024, 1, 10, 12, 2, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(60),
                interval_end: None,
            },
        ];
        repository.save_batch(measurements).unwrap();
        // The hour-of-day radars read from the hourly rollup, so refresh the
        // rollups for the inserted range first.
        repository
            .refresh_rollups(at(2024, 1, 10, 12, 0, 0), at(2024, 1, 10, 12, 6, 0))
            .unwrap();

        let from = at(2024, 1, 10, 11, 0, 0);
        let to = at(2024, 1, 10, 13, 0, 0);
        let origin = at(2024, 1, 10, 0, 0, 0);
        let channels = [
            value_objects::ChannelId(channel_a),
            value_objects::ChannelId(channel_b),
        ];

        // sum_buckets: 5-minute buckets aligned to local Berlin time (UTC+1 in
        // January), so 12:00Z and 12:02Z fall into the same bucket starting 12:00Z.
        let buckets = repository
            .sum_buckets(
                from,
                to,
                BucketGranularity::Fixed { seconds: 300 },
                origin,
                "Europe/Berlin",
                &channels,
                None,
            )
            .unwrap();
        assert_eq!(buckets.len(), 2, "two distinct 5-minute buckets have data");
        assert_eq!(buckets[0].start, at(2024, 1, 10, 12, 0, 0));
        assert_eq!(buckets[0].total, 37, "10 + 20 (A) + 7 (B)");
        assert_eq!(buckets[1].start, at(2024, 1, 10, 12, 5, 0));
        assert_eq!(buckets[1].total, 5);

        // sum_buckets_by_channel: each row carries its channel id.
        let per_channel = repository
            .sum_buckets_by_channel(
                from,
                to,
                BucketGranularity::Fixed { seconds: 300 },
                origin,
                "Europe/Berlin",
                &channels,
                None,
            )
            .unwrap();
        let by_key: std::collections::HashMap<(Uuid, chrono::DateTime<Utc>), i64> = per_channel
            .iter()
            .map(|row| ((row.channel_id, row.start), row.total))
            .collect();
        assert_eq!(by_key[&(channel_a, at(2024, 1, 10, 12, 0, 0))], 30);
        assert_eq!(by_key[&(channel_a, at(2024, 1, 10, 12, 5, 0))], 5);
        assert_eq!(by_key[&(channel_b, at(2024, 1, 10, 12, 0, 0))], 7);

        // sum_weekdays: 2024-01-10 is a Wednesday (ISO 3).
        let weekdays = repository
            .sum_weekdays(from, to, "Europe/Berlin", &channels, None)
            .unwrap();
        assert_eq!(weekdays.len(), 1);
        assert_eq!(weekdays[0].weekday, 3);
        assert_eq!(weekdays[0].total, 42);

        // sum_hours: all four measurements fall into local hour 13 (Berlin is
        // UTC+1 in January), so one hour-of-day row carries the whole total.
        let hours = repository
            .sum_hours(from, to, "Europe/Berlin", &channels, None)
            .unwrap();
        assert_eq!(hours.len(), 1);
        assert_eq!(hours[0].hour, 13);
        assert_eq!(hours[0].total, 42);

        // sum_hours_by_channel: each row carries its channel id and local hour.
        let hours_by_channel = repository
            .sum_hours_by_channel(from, to, "Europe/Berlin", &channels, None)
            .unwrap();
        assert_eq!(hours_by_channel.len(), 2);
        let by_channel: std::collections::HashMap<(Uuid, u8), i64> = hours_by_channel
            .iter()
            .map(|row| ((row.channel_id, row.hour), row.total))
            .collect();
        assert_eq!(by_channel[&(channel_a, 13)], 35);
        assert_eq!(by_channel[&(channel_b, 13)], 7);

        // sum_by_channel over the same window.
        let totals = repository
            .sum_by_channel(from, to, &channels, None)
            .unwrap();
        let by_id: std::collections::HashMap<Uuid, i64> = totals
            .iter()
            .map(|row| (row.channel_id, row.total))
            .collect();
        assert_eq!(by_id[&channel_a], 35);
        assert_eq!(by_id[&channel_b], 7);
    }

    #[test]
    fn calendar_buckets_align_to_local_month_and_weekdays_by_channel() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .with_tag("16-alpine")
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(900);
        let data_source_id = Uuid::from_u128(910);
        let channel_a = Uuid::from_u128(920);
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id, timezone) \
                 VALUES ($1, $2, $3, $4, $5)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                    &"Europe/Berlin",
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[&channel_a, &station_id, &"A", &"channel a"],
            )
            .unwrap();

        let at = |y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32| {
            Utc.with_ymd_and_hms(y, mo, d, h, mi, s).single().unwrap()
        };
        let save = |value: i64, when: chrono::DateTime<Utc>| {
            repository
                .save(Measurement {
                    id: value_objects::Id(0),
                    value: value_objects::Value(value),
                    channel_id: value_objects::ChannelId(channel_a),
                    timestamp: value_objects::Timestamp(when),
                    resolution_seconds: value_objects::ResolutionSeconds(3600),
                    interval_end: None,
                })
                .unwrap();
        };
        // Three distinct months (midday UTC, so each lands inside its own local
        // calendar month in Berlin).
        save(10, at(2024, 1, 10, 12, 0, 0));
        save(20, at(2024, 2, 10, 12, 0, 0));
        save(30, at(2024, 3, 10, 12, 0, 0));
        // Calendar month buckets read from the daily rollup.
        repository
            .refresh_rollups(at(2024, 1, 10, 0, 0, 0), at(2024, 3, 11, 0, 0, 0))
            .unwrap();

        let from = at(2024, 1, 1, 0, 0, 0);
        let to = at(2024, 4, 1, 0, 0, 0);
        let channels = [value_objects::ChannelId(channel_a)];

        // Calendar month buckets, aligned to local (Berlin) midnight.
        let buckets = repository
            .sum_buckets(
                from,
                to,
                BucketGranularity::Month,
                from,
                "Europe/Berlin",
                &channels,
                None,
            )
            .unwrap();
        assert_eq!(buckets.len(), 3, "one bucket per local calendar month");
        assert_eq!(
            buckets[0].start,
            at(2023, 12, 31, 23, 0, 0),
            "Jan 1 00:00 Berlin"
        );
        assert_eq!(
            buckets[1].start,
            at(2024, 1, 31, 23, 0, 0),
            "Feb 1 00:00 Berlin"
        );
        assert_eq!(
            buckets[2].start,
            at(2024, 2, 29, 23, 0, 0),
            "Mar 1 00:00 Berlin"
        );
        assert_eq!(buckets[0].total, 10);
        assert_eq!(buckets[1].total, 20);
        assert_eq!(buckets[2].total, 30);

        // Per-channel weekday totals over the window (Wed Jan 10 + Sat Feb 10).
        let weekdays = repository
            .sum_weekdays_by_channel(from, to, "Europe/Berlin", &channels, None)
            .unwrap();
        let by_weekday: std::collections::HashMap<u8, i64> = weekdays
            .iter()
            .map(|row| (row.weekday, row.total))
            .collect();
        assert_eq!(by_weekday[&3], 10, "Wednesday");
        assert_eq!(by_weekday[&6], 20, "Saturday");
    }

    #[test]
    fn sum_by_month_groups_by_local_calendar_month() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .with_tag("16-alpine")
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(800);
        let data_source_id = Uuid::from_u128(810);
        let channel_a = Uuid::from_u128(300);
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id, timezone) \
                 VALUES ($1, $2, $3, $4, $5)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                    &"Europe/Berlin",
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[&channel_a, &station_id, &"A", &"channel a"],
            )
            .unwrap();

        let at = |y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32| {
            Utc.with_ymd_and_hms(y, mo, d, h, mi, s).single().unwrap()
        };
        let measurements = vec![
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(10),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2024, 1, 10, 12, 0, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            },
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(20),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2023, 12, 20, 12, 0, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            },
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(5),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2023, 12, 21, 12, 0, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            },
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(7),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2023, 6, 15, 12, 0, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            },
            // 2023-12-31 23:30Z is 2024-01-01 00:30 local (Berlin CET), so it
            // belongs to January 2024, not December 2023.
            Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(3),
                channel_id: value_objects::ChannelId(channel_a),
                timestamp: value_objects::Timestamp(at(2023, 12, 31, 23, 30, 0)),
                resolution_seconds: value_objects::ResolutionSeconds(3600),
                interval_end: None,
            },
        ];
        repository.save_batch(measurements).unwrap();
        // Monthly totals read from the daily rollup.
        repository
            .refresh_rollups(at(2023, 6, 15, 0, 0, 0), at(2024, 1, 11, 0, 0, 0))
            .unwrap();

        let months = repository
            .sum_by_month(
                "Europe/Berlin",
                &[value_objects::ChannelId(channel_a)],
                None,
            )
            .unwrap();
        assert_eq!(
            months,
            vec![
                crate::core::domain::measurements::repository_port::MonthTotal {
                    year: 2023,
                    month: 6,
                    total: 7,
                },
                crate::core::domain::measurements::repository_port::MonthTotal {
                    year: 2023,
                    month: 12,
                    total: 25,
                },
                crate::core::domain::measurements::repository_port::MonthTotal {
                    year: 2024,
                    month: 1,
                    total: 13,
                },
            ],
            "grouped by local calendar month, ascending by year then month"
        );
    }

    /// A running Postgres instance plus the repository and channel under test.
    struct TestRepo {
        repository: PostgresMeasurementRepository,
        /// The same pool the repository uses, so a test can seed and inspect rows
        /// the repository has no API for (a second channel, the state row).
        pool: PgPool,
        _container: Container<Postgres>,
    }

    /// Boots a test container, runs the migrations and inserts the data-source →
    /// station → channel chain so measurement rows can reference a real channel.
    fn test_repository() -> TestRepo {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(900);
        let data_source_id = Uuid::from_u128(910);
        let channel_uuid = channel_id().0;
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id) VALUES ($1, $2, $3, $4)",
                &[
                    &station_id,
                    &"Test station",
                    &"Test station description",
                    &data_source_id,
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[
                    &channel_uuid,
                    &station_id,
                    &"Test channel",
                    &"Test channel description",
                ],
            )
            .unwrap();

        TestRepo {
            repository,
            pool,
            _container: postgres,
        }
    }

    /// The schema V33–V35 produce, exercised on the same fresh database the
    /// other tests migrate from scratch (V1 → V35).
    ///
    /// It asserts the shape after the swap, that the redundant index V33 drops is
    /// really gone, and — the load-bearing part — that the two guards still
    /// reject what they always rejected: a duplicate natural key (unique
    /// constraint) and an overlapping interval (the trigger, now served by that
    /// unique index alone). The last block proves the guard still works without
    /// `measurements_channel_resolution_time_idx`: this is functional, not a
    /// reading of an `EXPLAIN` plan.
    #[test]
    fn migration_v33_v35_gives_measurements_a_bigint_identity_id() {
        let TestRepo {
            repository,
            pool,
            _container,
        } = test_repository();
        let mut client = pool.get().unwrap();

        // `id` is a bigint identity, NOT NULL, and the only primary-key column;
        // the dead `measurement_id` staging column is gone.
        let column = client
            .query_one(
                "SELECT data_type, is_nullable, is_identity, identity_generation \
                   FROM information_schema.columns \
                  WHERE table_schema = 'public' AND table_name = 'measurements' AND column_name = 'id'",
                &[],
            )
            .unwrap();
        assert_eq!(column.get::<_, String>(0), "bigint", "id must be a bigint");
        assert_eq!(column.get::<_, String>(1), "NO", "id must be NOT NULL");
        assert_eq!(column.get::<_, String>(2), "YES", "id must be an identity");
        assert_eq!(column.get::<_, String>(3), "ALWAYS");

        let staged: i64 = client
            .query_one(
                "SELECT count(*) FROM information_schema.columns \
                  WHERE table_name = 'measurements' AND column_name = 'measurement_id'",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(staged, 0, "V35 renames the column instead of leaving it");

        let pkey_columns = column_names(
            &mut client,
            "SELECT a.attname \
               FROM pg_constraint c \
               JOIN pg_class t ON t.oid = c.conrelid \
               JOIN unnest(c.conkey) WITH ORDINALITY AS k(attnum, ord) ON TRUE \
               JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum \
              WHERE t.relname = 'measurements' AND c.contype = 'p' \
              ORDER BY k.ord",
        );
        assert_eq!(pkey_columns, vec!["id".to_string()]);

        // V34 names the sequence explicitly, so the rename in V35 does not leave
        // the live sequence called measurements_measurement_id_seq.
        let sequences = column_names(
            &mut client,
            "SELECT c.relname \
               FROM pg_class c \
               JOIN pg_depend d ON d.objid = c.oid AND d.deptype = 'i' \
               JOIN pg_class t ON t.oid = d.refobjid \
              WHERE c.relkind = 'S' AND t.relname = 'measurements' \
              ORDER BY c.relname",
        );
        assert_eq!(
            sequences,
            vec!["measurements_id_seq".to_string()],
            "the identity sequence must carry the final column name"
        );

        // V33's index is gone; the unique constraint it was redundant to survived.
        let dropped: bool = client
            .query_one(
                "SELECT to_regclass('public.measurements_channel_resolution_time_idx') IS NULL",
                &[],
            )
            .unwrap()
            .get(0);
        assert!(dropped, "V33 must drop the redundant overlap index");
        let unique_columns = column_names(
            &mut client,
            "SELECT a.attname \
               FROM pg_constraint c \
               JOIN pg_class t ON t.oid = c.conrelid \
               JOIN unnest(c.conkey) WITH ORDINALITY AS k(attnum, ord) ON TRUE \
               JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum \
              WHERE t.relname = 'measurements' AND c.contype = 'u' \
                AND c.conname = 'measurements_channel_timestamp_resolution_key' \
              ORDER BY k.ord",
        );
        assert_eq!(
            unique_columns,
            vec![
                "channel_id".to_string(),
                "timestamp".to_string(),
                "resolution_seconds".to_string()
            ]
        );

        let triggers: i64 = client
            .query_one(
                "SELECT count(*) FROM pg_trigger \
                  WHERE tgrelid = 'measurements'::regclass AND tgname = 'measurements_no_overlap' \
                    AND NOT tgisinternal",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(triggers, 1, "the overlap trigger must still be installed");

        // An INSERT that never names `id` gets sequential values, starting at 1
        // on the fresh schema.
        let channel = channel_id().0;
        let first = timestamp(1_000_000);
        let ids: Vec<i64> = client
            .query(
                "INSERT INTO measurements (value, channel_id, timestamp, resolution_seconds) \
                 VALUES (1, $1, $2, 900), \
                        (2, $1, $2::timestamptz + interval '900 seconds', 900), \
                        (3, $1, $2::timestamptz + interval '1800 seconds', 900) \
                 RETURNING id",
                &[&channel, &first],
            )
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(
            ids,
            vec![1, 2, 3],
            "the identity starts at 1 and increments once per inserted row"
        );

        // Duplicate natural key → the unique constraint, not the trigger.
        let duplicate = client
            .execute(
                "INSERT INTO measurements (value, channel_id, timestamp, resolution_seconds) \
                 VALUES (9, $1, $2, 900)",
                &[&channel, &first],
            )
            .unwrap_err();
        assert_eq!(
            duplicate.code().map(|code| code.code()),
            Some("23505"),
            "a duplicate natural key must still be a unique violation: {duplicate}"
        );

        // Overlapping interval → the trigger, which V33 left without an index of
        // its own. It has to reject the row, not fall back to a scan that misses it.
        let overlap = client
            .execute(
                "INSERT INTO measurements (value, channel_id, timestamp, resolution_seconds) \
                 VALUES (9, $1, $2::timestamptz + interval '30 seconds', 900)",
                &[&channel, &first],
            )
            .unwrap_err();
        assert_eq!(
            overlap.code().map(|code| code.code()),
            Some("23514"),
            "an overlapping interval must still be a check violation: {overlap}"
        );

        // The production write path never names the id either, and reads it back.
        repository
            .save_batch(vec![Measurement {
                id: value_objects::Id(0),
                value: value_objects::Value(4),
                channel_id: channel_id(),
                timestamp: value_objects::Timestamp(first + chrono::Duration::seconds(2700)),
                resolution_seconds: value_objects::ResolutionSeconds(900),
                interval_end: None,
            }])
            .unwrap();
        let stored = repository.find_by_channel_id(channel_id()).unwrap();
        assert!(
            stored.iter().all(|measurement| measurement.id.0 > 0),
            "every stored row must carry a database-generated id: {stored:?}"
        );
    }

    /// The first column of every row a catalog query returns.
    fn column_names(client: &mut postgres::Client, query: &str) -> Vec<String> {
        client
            .query(query, &[])
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect()
    }

    #[test]
    fn natural_key_distinguishes_resolutions_at_the_same_timestamp() {
        // Binding `_container` explicitly keeps the Postgres container alive for
        // the whole test (`let TestRepo { repository, .. }` would drop it here).
        let TestRepo {
            repository,
            pool: _,
            _container,
        } = test_repository();
        let at = timestamp(1_000_000);
        let five_min = Measurement {
            id: value_objects::Id(0),
            value: value_objects::Value(5),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(at),
            resolution_seconds: value_objects::ResolutionSeconds(300),
            interval_end: Some(at + chrono::Duration::seconds(300)),
        };
        let one_hour = Measurement {
            id: value_objects::Id(0),
            value: value_objects::Value(60),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(at),
            resolution_seconds: value_objects::ResolutionSeconds(3600),
            interval_end: Some(at + chrono::Duration::seconds(3600)),
        };

        repository.save(five_min.clone()).unwrap();
        repository.save(one_hour.clone()).unwrap();
        let stored = repository.find_by_channel_id(channel_id()).unwrap();
        assert_eq!(
            stored.len(),
            2,
            "same channel+timestamp with different resolutions must both persist"
        );
        assert!(
            stored
                .iter()
                .any(|m| m.resolution_seconds.0 == 300 && m.value.0 == 5)
        );
        assert!(
            stored
                .iter()
                .any(|m| m.resolution_seconds.0 == 3600 && m.value.0 == 60)
        );

        // Re-inserting the same (channel, timestamp, resolution) is idempotent.
        repository.save(one_hour.clone()).unwrap();
        assert_eq!(
            repository.find_by_channel_id(channel_id()).unwrap().len(),
            2,
            "the 3-column natural key must collapse duplicates"
        );
    }

    #[test]
    fn sum_filters_by_resolution() {
        let TestRepo {
            repository,
            pool: _,
            _container,
        } = test_repository();
        let base = timestamp(3_000_000);
        let five_min = Measurement {
            id: value_objects::Id(0),
            value: value_objects::Value(5),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(base),
            resolution_seconds: value_objects::ResolutionSeconds(300),
            interval_end: None,
        };
        let one_hour = Measurement {
            id: value_objects::Id(0),
            value: value_objects::Value(60),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(base),
            resolution_seconds: value_objects::ResolutionSeconds(3600),
            interval_end: None,
        };
        repository.save_batch(vec![five_min, one_hour]).unwrap();

        let window_to = base + chrono::Duration::seconds(3600);
        let all = repository
            .sum(base, window_to, &[channel_id()], None)
            .unwrap();
        assert_eq!(
            all, 65,
            "no filter sums every resolution (legacy behaviour)"
        );
        let only_hourly = repository
            .sum(base, window_to, &[channel_id()], Some(3600))
            .unwrap();
        assert_eq!(only_hourly, 60);
        let only_5min = repository
            .sum(base, window_to, &[channel_id()], Some(300))
            .unwrap();
        assert_eq!(only_5min, 5);
    }

    #[test]
    fn latest_by_channel_returns_the_newest_timestamp_per_channel() {
        let TestRepo {
            repository,
            pool: _,
            _container,
        } = test_repository();
        let base = timestamp(5_000_000);
        let channel = channel_id();
        repository
            .save_batch(vec![
                Measurement {
                    id: value_objects::Id(0),
                    value: value_objects::Value(1),
                    channel_id: channel,
                    timestamp: value_objects::Timestamp(base),
                    resolution_seconds: value_objects::ResolutionSeconds(300),
                    interval_end: None,
                },
                Measurement {
                    id: value_objects::Id(0),
                    value: value_objects::Value(2),
                    channel_id: channel,
                    timestamp: value_objects::Timestamp(base + chrono::Duration::seconds(600)),
                    resolution_seconds: value_objects::ResolutionSeconds(300),
                    interval_end: None,
                },
            ])
            .unwrap();

        let latest = repository.latest_by_channel(&[channel]).unwrap();
        assert_eq!(latest.len(), 1, "one entry per channel");
        assert_eq!(latest[0].channel_id, channel.0);
        assert_eq!(latest[0].timestamp, base + chrono::Duration::seconds(600));

        // Channels without measurements are not reported (the query only reads,
        // so an unknown channel id is fine here).
        let missing = value_objects::ChannelId(Uuid::new_v4());
        assert!(repository.latest_by_channel(&[missing]).unwrap().is_empty());
    }

    #[test]
    fn earliest_by_channel_returns_the_oldest_timestamp_per_channel() {
        let TestRepo {
            repository,
            pool: _,
            _container,
        } = test_repository();
        let base = timestamp(5_000_000);
        let channel = channel_id();
        repository
            .save_batch(vec![
                Measurement {
                    id: value_objects::Id(0),
                    value: value_objects::Value(1),
                    channel_id: channel,
                    timestamp: value_objects::Timestamp(base),
                    resolution_seconds: value_objects::ResolutionSeconds(300),
                    interval_end: None,
                },
                Measurement {
                    id: value_objects::Id(0),
                    value: value_objects::Value(2),
                    channel_id: channel,
                    timestamp: value_objects::Timestamp(base + chrono::Duration::seconds(600)),
                    resolution_seconds: value_objects::ResolutionSeconds(300),
                    interval_end: None,
                },
            ])
            .unwrap();

        let earliest = repository.earliest_by_channel(&[channel]).unwrap();
        assert_eq!(earliest.len(), 1, "one entry per channel");
        assert_eq!(earliest[0].channel_id, channel.0);
        assert_eq!(earliest[0].timestamp, base, "the oldest timestamp is kept");

        // Channels without measurements are not reported.
        let missing = value_objects::ChannelId(Uuid::new_v4());
        assert!(
            repository
                .earliest_by_channel(&[missing])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_overlapping_intervals_at_the_same_resolution() {
        let TestRepo {
            repository,
            pool: _,
            _container,
        } = test_repository();
        let at = timestamp(4_000_000);
        let first = Measurement {
            id: value_objects::Id(0),
            value: value_objects::Value(1),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(at),
            resolution_seconds: value_objects::ResolutionSeconds(60),
            interval_end: Some(at + chrono::Duration::seconds(60)),
        };
        repository.save(first).unwrap();

        // A 60-second row starting one second later overlaps the first interval:
        // the database exclusion guard must reject it as corrupt data.
        let overlap = Measurement {
            id: value_objects::Id(0),
            value: value_objects::Value(2),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(at + chrono::Duration::seconds(1)),
            resolution_seconds: value_objects::ResolutionSeconds(60),
            interval_end: Some(at + chrono::Duration::seconds(61)),
        };
        assert!(
            repository.save(overlap).is_err(),
            "an overlapping row at the same resolution must be rejected"
        );

        // A back-to-back row (starting exactly at the previous exclusive end) is
        // adjacent, not overlapping, and must be accepted.
        let adjacent = Measurement {
            id: value_objects::Id(0),
            value: value_objects::Value(3),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(at + chrono::Duration::seconds(60)),
            resolution_seconds: value_objects::ResolutionSeconds(60),
            interval_end: Some(at + chrono::Duration::seconds(120)),
        };
        repository.save(adjacent).unwrap();
        assert_eq!(
            repository.find_by_channel_id(channel_id()).unwrap().len(),
            2
        );
    }

    #[test]
    fn rollups_aggregate_daily_and_hourly_totals() {
        let database_user = "bike_counter_test_user";
        let database_password = "bike_counter_test_password";
        let database_name = "bike_counter_test";
        let postgres = Postgres::default()
            .with_user(database_user)
            .with_password(database_password)
            .with_db_name(database_name)
            .start()
            .unwrap();
        let database_url = format!(
            "postgres://127.0.0.1:{}/{}",
            postgres.get_host_port_ipv4(5432).unwrap(),
            database_name
        );
        let configuration = DatabaseConfiguration::new(
            database_url,
            database_user.to_string(),
            database_password.to_string(),
            database_name.to_string(),
        )
        .unwrap();
        let pool = create_pool(&configuration).unwrap();
        let repository = PostgresMeasurementRepository::new(&pool);

        let station_id = Uuid::from_u128(500);
        let data_source_id = Uuid::from_u128(510);
        let setup_channel_id = Uuid::from_u128(520);
        let mut setup_client = PostgresConfig::from_str(configuration.database_url()).unwrap();
        setup_client
            .user(configuration.user())
            .password(configuration.password())
            .dbname(configuration.database_name());
        let mut setup_client = setup_client.connect(NoTls).unwrap();
        setup_client
            .execute(
                "INSERT INTO data_sources (id, name, provider_type) VALUES ($1, $2, $3)",
                &[&data_source_id, &"Test data source", &"test_provider"],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO counting_stations (id, name, description, data_source_id, timezone) \
                 VALUES ($1, $2, $3, $4, $5)",
                &[
                    &station_id,
                    &"Berlin station",
                    &"Station in Europe/Berlin",
                    &data_source_id,
                    &"Europe/Berlin",
                ],
            )
            .unwrap();
        setup_client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) \
                 VALUES ($1, $2, $3, $4)",
                &[
                    &setup_channel_id,
                    &station_id,
                    &"Berlin channel",
                    &"Berlin channel description",
                ],
            )
            .unwrap();

        // 00:30 UTC = 01:30 Berlin, 01:30 UTC = 02:30 Berlin, and
        // 22:30 UTC = 23:30 Berlin on the next day (CET, UTC+1).
        let t1 = Utc
            .with_ymd_and_hms(2024, 1, 10, 0, 30, 0)
            .single()
            .unwrap();
        let t2 = Utc
            .with_ymd_and_hms(2024, 1, 10, 1, 30, 0)
            .single()
            .unwrap();
        let t3 = Utc
            .with_ymd_and_hms(2024, 1, 11, 22, 30, 0)
            .single()
            .unwrap();

        let make = |id: i64, value: i64, at: chrono::DateTime<Utc>| Measurement {
            id: value_objects::Id(id),
            value: value_objects::Value(value),
            channel_id: value_objects::ChannelId(setup_channel_id),
            timestamp: value_objects::Timestamp(at),
            resolution_seconds: value_objects::ResolutionSeconds(3600),
            interval_end: None,
        };
        repository
            .save_batch(vec![make(1, 10, t1), make(2, 20, t2), make(3, 5, t3)])
            .unwrap();

        let channel_ids = vec![value_objects::ChannelId(setup_channel_id)];
        // Berlin local day 2024-01-10 starts at 2024-01-09 23:00 UTC.
        let from = Utc.with_ymd_and_hms(2024, 1, 9, 23, 0, 0).single().unwrap();
        let to = Utc
            .with_ymd_and_hms(2024, 1, 11, 23, 0, 0)
            .single()
            .unwrap();

        repository
            .refresh_rollups(t1, t3 + chrono::Duration::seconds(1))
            .unwrap();

        assert_eq!(
            repository
                .sum_daily(from, to, "Europe/Berlin", &channel_ids, None)
                .unwrap(),
            35
        );
        let by_channel = repository
            .sum_daily_by_channel(from, to, "Europe/Berlin", &channel_ids, None)
            .unwrap();
        assert_eq!(by_channel.len(), 1);
        assert_eq!(by_channel[0].channel_id, setup_channel_id);
        assert_eq!(by_channel[0].total, 35);

        let months = repository
            .sum_by_month("Europe/Berlin", &channel_ids, None)
            .unwrap();
        assert_eq!(months.len(), 1);
        assert_eq!(months[0].year, 2024);
        assert_eq!(months[0].month, 1);
        assert_eq!(months[0].total, 35);

        let hours = repository
            .sum_hours(from, to, "Europe/Berlin", &channel_ids, None)
            .unwrap();
        assert_eq!(hours.len(), 3);
        assert_eq!(hours[0].hour, 1);
        assert_eq!(hours[0].total, 10);
        assert_eq!(hours[1].hour, 2);
        assert_eq!(hours[1].total, 20);
        assert_eq!(hours[2].hour, 23);
        assert_eq!(hours[2].total, 5);

        let hour_channels = repository
            .sum_hours_by_channel(from, to, "Europe/Berlin", &channel_ids, None)
            .unwrap();
        assert_eq!(hour_channels.len(), 3);
        assert_eq!(hour_channels[0].channel_id, setup_channel_id);
        assert_eq!(hour_channels[0].hour, 1);
        assert_eq!(hour_channels[0].total, 10);

        let buckets = repository
            .sum_buckets(
                from,
                to,
                BucketGranularity::Day,
                from,
                "Europe/Berlin",
                &channel_ids,
                None,
            )
            .unwrap();
        assert_eq!(buckets.len(), 2);
        assert_eq!(
            buckets[0].start,
            Utc.with_ymd_and_hms(2024, 1, 9, 23, 0, 0).single().unwrap()
        );
        assert_eq!(buckets[0].total, 30);
        assert_eq!(
            buckets[1].start,
            Utc.with_ymd_and_hms(2024, 1, 10, 23, 0, 0)
                .single()
                .unwrap()
        );
        assert_eq!(buckets[1].total, 5);

        let bucket_channels = repository
            .sum_buckets_by_channel(
                from,
                to,
                BucketGranularity::Day,
                from,
                "Europe/Berlin",
                &channel_ids,
                None,
            )
            .unwrap();
        assert_eq!(bucket_channels.len(), 2);
        assert_eq!(bucket_channels[0].channel_id, setup_channel_id);
        assert_eq!(bucket_channels[0].total, 30);

        assert_eq!(repository.measurement_bounds().unwrap(), Some((t1, t3)));

        // Re-running the refresh over the same range is idempotent.
        repository
            .refresh_rollups(t1, t3 + chrono::Duration::seconds(1))
            .unwrap();
        assert_eq!(
            repository
                .sum_daily(from, to, "Europe/Berlin", &channel_ids, None)
                .unwrap(),
            35
        );

        // A mid-day refresh range must rebuild the whole containing local day
        // (not just the in-range slice), so the day never gets undercounted.
        repository
            .refresh_rollups(t1, t2 + chrono::Duration::seconds(1))
            .unwrap();
        assert_eq!(
            repository
                .sum_daily(from, to, "Europe/Berlin", &channel_ids, None)
                .unwrap(),
            35
        );
    }

    #[test]
    fn channel_bounds_and_the_readiness_flag_gate_the_rollup_reads() {
        let TestRepo {
            repository,
            pool: _,
            _container,
        } = test_repository();
        let base = Utc.with_ymd_and_hms(2024, 3, 1, 0, 0, 0).single().unwrap();
        let ids = vec![channel_id()];
        let make = |id: i64, value: i64, at: chrono::DateTime<Utc>| Measurement {
            id: value_objects::Id(id),
            value: value_objects::Value(value),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(at),
            resolution_seconds: value_objects::ResolutionSeconds(3600),
            interval_end: None,
        };
        let first = base + chrono::Duration::minutes(30);
        let last = base + chrono::Duration::hours(3);
        repository
            .save_batch(vec![make(1, 10, first), make(2, 20, last)])
            .unwrap();

        let day_from = base;
        let day_to = base + chrono::Duration::days(1);

        // A fresh migration seeds `backfilled = false`, so the analytics read the
        // raw table: a not-yet-built rollup never shows up as zero.
        assert!(!repository.rollups_ready().unwrap());
        assert_eq!(
            repository
                .sum_daily(day_from, day_to, "UTC", &ids, None)
                .unwrap(),
            30
        );

        // Before the first refresh there is no bounds row, so the reader falls
        // back to the raw earliest/latest for that channel.
        let cold = repository.channel_bounds(&ids).unwrap();
        assert_eq!(cold.len(), 1);
        assert_eq!(cold[0].channel_id, channel_id().0);
        assert_eq!(cold[0].first, first);
        assert_eq!(cold[0].last, last);
        // The raw fallback cannot know the native width: it stays unknown.
        assert_eq!(cold[0].resolution_seconds, None);

        // A refresh populates the rollups, the bounds aggregate and the cached
        // global bounds.
        repository
            .refresh_rollups(first, last + chrono::Duration::seconds(1))
            .unwrap();
        let stored = repository.channel_bounds(&ids).unwrap();
        assert_eq!(stored[0].first, first);
        assert_eq!(stored[0].last, last);
        // The rollup job persists the channel's coarsest native width.
        assert_eq!(stored[0].resolution_seconds, Some(3600));
        assert_eq!(
            repository.measurement_bounds().unwrap(),
            Some((first, last))
        );

        // The bounds only widen: an earlier measurement merged in by a later
        // refresh pulls `first` back without moving `last`. It uses a different
        // resolution because the overlap guard is per (channel, resolution), so a
        // second 3600 s interval this close would (correctly) be rejected.
        let earlier = base + chrono::Duration::minutes(1);
        repository
            .save_batch(vec![Measurement {
                id: value_objects::Id(3),
                value: value_objects::Value(7),
                channel_id: channel_id(),
                timestamp: value_objects::Timestamp(earlier),
                resolution_seconds: value_objects::ResolutionSeconds(60),
                interval_end: None,
            }])
            .unwrap();
        repository
            .refresh_rollups(earlier, earlier + chrono::Duration::seconds(1))
            .unwrap();
        let widened = repository.channel_bounds(&ids).unwrap();
        assert_eq!(widened[0].first, earlier);
        assert_eq!(widened[0].last, last);
        // A finer row does not lower the stored width (it is the coarsest).
        assert_eq!(widened[0].resolution_seconds, Some(3600));

        // A coarser row raises it: this is what a mixed-resolution source
        // reports, and the clamp then serves every request at the daily width.
        let daily = base + chrono::Duration::hours(6);
        repository
            .save_batch(vec![Measurement {
                id: value_objects::Id(4),
                value: value_objects::Value(3),
                channel_id: channel_id(),
                timestamp: value_objects::Timestamp(daily),
                resolution_seconds: value_objects::ResolutionSeconds(86_400),
                interval_end: None,
            }])
            .unwrap();
        repository
            .refresh_rollups(daily, daily + chrono::Duration::seconds(1))
            .unwrap();
        assert_eq!(
            repository.channel_bounds(&ids).unwrap()[0].resolution_seconds,
            Some(86_400)
        );

        // Completing the backfill switches the reads over to the rollup; the value
        // is unchanged because the rollup is exact.
        repository.mark_rollups_ready().unwrap();
        assert!(repository.rollups_ready().unwrap());
        assert_eq!(
            repository
                .sum_daily(day_from, day_to, "UTC", &ids, None)
                .unwrap(),
            40,
            "37 from the hourly rows plus the 3 of the daily-resolution row"
        );
    }

    #[test]
    fn cold_start_rollup_reads_fall_back_to_the_raw_table() {
        let TestRepo {
            repository,
            pool: _,
            _container,
        } = test_repository();
        // The test station defaults to UTC.
        let base = Utc.with_ymd_and_hms(2024, 5, 1, 0, 0, 0).single().unwrap();
        let make = |id: i64, value: i64, at: chrono::DateTime<Utc>| Measurement {
            id: value_objects::Id(id),
            value: value_objects::Value(value),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(at),
            resolution_seconds: value_objects::ResolutionSeconds(3600),
            interval_end: None,
        };
        let from = base;
        let to = base + chrono::Duration::days(1);
        repository
            .save_batch(vec![
                make(1, 10, base + chrono::Duration::hours(1)),
                make(2, 20, base + chrono::Duration::hours(2)),
            ])
            .unwrap();
        let ids = vec![channel_id()];

        assert!(!repository.rollups_ready().unwrap());
        assert!(
            repository.channel_bounds(&[]).unwrap().is_empty(),
            "an empty channel list short-circuits"
        );
        // The global bounds fall back to the raw MIN/MAX while the bounds table is
        // still empty.
        assert_eq!(
            repository.measurement_bounds().unwrap(),
            Some((
                base + chrono::Duration::hours(1),
                base + chrono::Duration::hours(2)
            ))
        );

        // Every rollup-backed read answers from the raw table while un-backfilled:
        // the hour radar (both variants), the monthly bar, the calendar bucket
        // series (both variants) and the per-channel daily sum.
        let hours = repository.sum_hours(from, to, "UTC", &ids, None).unwrap();
        assert_eq!(hours.len(), 2);
        assert_eq!(hours[0].hour, 1);
        assert_eq!(hours[0].total, 10);
        let hour_channels = repository
            .sum_hours_by_channel(from, to, "UTC", &ids, None)
            .unwrap();
        assert_eq!(hour_channels[0].hour, 1);
        assert_eq!(hour_channels[0].total, 10);
        let months = repository.sum_by_month("UTC", &ids, None).unwrap();
        assert_eq!(months.len(), 1);
        assert_eq!(months[0].total, 30);
        let buckets = repository
            .sum_buckets(from, to, BucketGranularity::Month, from, "UTC", &ids, None)
            .unwrap();
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].total, 30);
        let bucket_channels = repository
            .sum_buckets_by_channel(from, to, BucketGranularity::Week, from, "UTC", &ids, None)
            .unwrap();
        assert_eq!(bucket_channels.len(), 1);
        assert_eq!(bucket_channels[0].total, 30);
        let daily_channels = repository
            .sum_daily_by_channel(from, to, "UTC", &ids, None)
            .unwrap();
        assert_eq!(daily_channels[0].total, 30);
        let weekdays_cold = repository
            .sum_weekdays(from, to, "UTC", &ids, None)
            .unwrap();
        assert_eq!(weekdays_cold.iter().map(|day| day.total).sum::<i64>(), 30);
        let weekday_channels_cold = repository
            .sum_weekdays_by_channel(from, to, "UTC", &ids, None)
            .unwrap();
        assert_eq!(
            weekday_channels_cold
                .iter()
                .map(|day| day.total)
                .sum::<i64>(),
            30
        );

        // After the backfill the same reads are answered by the rollups.
        repository.refresh_rollups(from, to).unwrap();
        repository.mark_rollups_ready().unwrap();
        let hours = repository.sum_hours(from, to, "UTC", &ids, None).unwrap();
        assert_eq!(hours[0].hour, 1);
        assert_eq!(hours[0].total, 10);
        let hour_channels = repository
            .sum_hours_by_channel(from, to, "UTC", &ids, None)
            .unwrap();
        assert_eq!(hour_channels[0].total, 10);
        assert_eq!(
            repository.sum_by_month("UTC", &ids, None).unwrap()[0].total,
            30
        );
        let buckets = repository
            .sum_buckets(from, to, BucketGranularity::Month, from, "UTC", &ids, None)
            .unwrap();
        assert_eq!(buckets[0].total, 30);
        let bucket_channels = repository
            .sum_buckets_by_channel(from, to, BucketGranularity::Week, from, "UTC", &ids, None)
            .unwrap();
        assert_eq!(bucket_channels[0].total, 30);

        // The weekday radar reads the rollup once ready and must agree with the
        // raw values captured before the backfill.
        assert_eq!(
            repository
                .sum_weekdays(from, to, "UTC", &ids, None)
                .unwrap(),
            weekdays_cold
        );
        assert_eq!(
            repository
                .sum_weekdays_by_channel(from, to, "UTC", &ids, None)
                .unwrap(),
            weekday_channels_cold
        );
    }

    /// A measurement in an explicit channel at an explicit width, for the tests
    /// that need a channel other than the default one.
    fn measurement_in(
        id: i64,
        value: i64,
        channel: value_objects::ChannelId,
        at: chrono::DateTime<Utc>,
        resolution_seconds: i64,
    ) -> Measurement {
        Measurement {
            id: value_objects::Id(id),
            value: value_objects::Value(value),
            channel_id: channel,
            timestamp: value_objects::Timestamp(at),
            resolution_seconds: value_objects::ResolutionSeconds(resolution_seconds),
            interval_end: None,
        }
    }

    /// The stored native width of one channel's bounds row, read around the
    /// repository so a test can assert on the row itself.
    fn stored_width(pool: &PgPool, channel: Uuid) -> Option<i64> {
        let mut client = pool.get().unwrap();
        client
            .query_opt(
                "SELECT resolution_seconds FROM measurement_channel_bounds WHERE channel_id = $1",
                &[&channel],
            )
            .unwrap()
            .and_then(|row| row.get::<_, Option<i64>>(0))
    }

    /// A repository whose default channel holds two measurements at `widths` (one
    /// hour and three hours past `base`), with the rollups and the bounds aggregate
    /// already built for that window. Returns the repository and the window.
    fn repository_with_rollups(
        base: chrono::DateTime<Utc>,
        widths: (i64, i64),
        first_id: i64,
    ) -> (TestRepo, chrono::DateTime<Utc>, chrono::DateTime<Utc>) {
        let test = test_repository();
        let first = base + chrono::Duration::hours(1);
        let last = base + chrono::Duration::hours(3);
        test.repository
            .save_batch(vec![
                measurement_in(first_id, 10, channel_id(), first, widths.0),
                measurement_in(first_id + 1, 20, channel_id(), last, widths.1),
            ])
            .unwrap();
        test.repository
            .refresh_rollups(first, last + chrono::Duration::seconds(1))
            .unwrap();
        (test, first, last)
    }

    #[test]
    fn the_bounds_upsert_does_not_fill_widths_outside_its_own_range() {
        let base = Utc.with_ymd_and_hms(2024, 3, 1, 0, 0, 0).single().unwrap();
        let (
            TestRepo {
                repository,
                pool,
                _container,
            },
            first,
            last,
        ) = repository_with_rollups(base, (3600, 3600), 1);
        assert_eq!(stored_width(&pool, channel_id().0), Some(3600));

        // A channel the refresh never reaches, in exactly the shape the pre-V29
        // migration left behind: the bounds row exists, its width does not, and the
        // already-built daily rollup could answer it.
        let untouched = Uuid::from_u128(101);
        let far = base + chrono::Duration::days(30);
        let mut client = pool.get().unwrap();
        client
            .execute(
                "INSERT INTO channels (id, counting_station_id, name, description) VALUES ($1, $2, $3, $4)",
                &[&untouched, &Uuid::from_u128(900), &"Untouched channel", &"test"],
            )
            .unwrap();
        client
            .execute(
                "INSERT INTO measurement_channel_bounds (channel_id, first_timestamp, last_timestamp) VALUES ($1, $2, $3)",
                &[&untouched, &far, &far],
            )
            .unwrap();
        client
            .execute(
                "INSERT INTO measurement_daily (channel_id, resolution_seconds, local_date, total) VALUES ($1, $2, $3, $4)",
                &[&untouched, &86_400_i64, &far.date_naive(), &7_i64],
            )
            .unwrap();
        drop(client);

        // A refresh of the first channel's range is a pure upsert: it must not fill
        // a width outside the range it re-aggregates.
        repository
            .refresh_rollups(first, last + chrono::Duration::seconds(1))
            .unwrap();
        assert_eq!(
            stored_width(&pool, untouched),
            None,
            "the steady-state upsert must not fill widths it does not refresh"
        );

        // The upsert still merges coarsest-wins: a coarser stored width is never
        // lowered by the finer rows of the refreshed range.
        let mut client = pool.get().unwrap();
        client
            .execute(
                "UPDATE measurement_channel_bounds SET resolution_seconds = $2 WHERE channel_id = $1",
                &[&channel_id().0, &86_400_i64],
            )
            .unwrap();
        drop(client);
        repository
            .refresh_rollups(first, last + chrono::Duration::seconds(1))
            .unwrap();
        assert_eq!(stored_width(&pool, channel_id().0), Some(86_400));
    }

    #[test]
    fn the_width_fill_fills_every_unknown_width_exactly_once() {
        let base = Utc.with_ymd_and_hms(2024, 4, 1, 0, 0, 0).single().unwrap();
        let (
            TestRepo {
                repository,
                pool,
                _container,
            },
            _,
            _,
        ) = repository_with_rollups(base, (3600, 3600), 11);

        // Recreate the upgrade state: the rollup is built, the bounds row exists,
        // its width is still unknown.
        let mut client = pool.get().unwrap();
        client
            .execute(
                "UPDATE measurement_channel_bounds SET resolution_seconds = NULL",
                &[],
            )
            .unwrap();
        drop(client);
        assert!(
            !repository.resolution_widths_filled().unwrap(),
            "a fresh migration starts with the one-time fill outstanding"
        );

        // The job's fill answers from the daily rollup and records that it ran.
        assert_eq!(repository.fill_resolution_widths().unwrap(), 1);
        assert_eq!(stored_width(&pool, channel_id().0), Some(3600));
        assert!(repository.resolution_widths_filled().unwrap());

        // A second run has nothing left to do and never overwrites a width that
        // was set in between (a later refresh seeing a coarser row).
        let mut client = pool.get().unwrap();
        client
            .execute(
                "UPDATE measurement_channel_bounds SET resolution_seconds = 7200 WHERE channel_id = $1",
                &[&channel_id().0],
            )
            .unwrap();
        drop(client);
        assert_eq!(repository.fill_resolution_widths().unwrap(), 0);
        assert_eq!(stored_width(&pool, channel_id().0), Some(7200));
        assert!(repository.resolution_widths_filled().unwrap());
    }

    #[test]
    fn rebuilding_the_rollups_restores_the_channel_widths() {
        let base = Utc.with_ymd_and_hms(2024, 5, 1, 0, 0, 0).single().unwrap();
        let (
            TestRepo {
                repository,
                pool,
                _container,
            },
            first,
            last,
        ) = repository_with_rollups(base, (3600, 86_400), 21);
        let ids = vec![channel_id()];
        assert_eq!(repository.fill_resolution_widths().unwrap(), 0);
        assert_eq!(stored_width(&pool, channel_id().0), Some(86_400));

        // A rebuild is the documented "truncate the targets, re-arm the job": the
        // readiness flag is reset by hand (nothing in the code clears it either),
        // and the width marker with it.
        let mut client = pool.get().unwrap();
        client
            .batch_execute(
                "TRUNCATE measurement_hourly, measurement_daily, measurement_channel_bounds",
            )
            .unwrap();
        client
            .execute(
                "UPDATE measurement_rollup_state SET backfilled = FALSE, resolution_widths_filled = FALSE",
                &[],
            )
            .unwrap();
        drop(client);
        assert_eq!(
            repository.channel_bounds(&ids).unwrap()[0].resolution_seconds,
            None,
            "an emptied bounds table reports the width as unknown (raw fallback)"
        );

        // The rebuild re-derives the widths from the raw rows, so the API never
        // stays on "unknown width" after a re-arm.
        repository
            .refresh_rollups(first, last + chrono::Duration::seconds(1))
            .unwrap();
        assert_eq!(stored_width(&pool, channel_id().0), Some(86_400));
        assert_eq!(
            repository.fill_resolution_widths().unwrap(),
            0,
            "nothing is left unknown once the rebuild re-aggregated the history"
        );
        assert!(repository.resolution_widths_filled().unwrap());
    }

    fn measurement(id: i64, value: i64) -> Measurement {
        Measurement {
            id: value_objects::Id(id),
            value: value_objects::Value(value),
            channel_id: channel_id(),
            timestamp: value_objects::Timestamp(timestamp(id)),
            // 1-second buckets: consecutive ids (one second apart) become adjacent,
            // non-overlapping intervals, satisfying the overlap guard.
            resolution_seconds: value_objects::ResolutionSeconds(1),
            interval_end: None,
        }
    }

    fn channel_id() -> value_objects::ChannelId {
        value_objects::ChannelId(Uuid::from_u128(100))
    }

    fn timestamp(seconds: i64) -> chrono::DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).single().unwrap()
    }

    /// The readiness answer is cached with an age, so a rebuild announced in the
    /// database is honoured on a process that already served the old answer — the
    /// exact case the previous `AtomicBool` made impossible.
    #[test]
    fn a_database_side_rebuild_is_noticed_once_the_cached_answer_expires() {
        let TestRepo {
            pool, _container, ..
        } = test_repository();
        // Long enough that the assertions below cannot race the expiry, short
        // enough to keep the suite quick.
        let repository = PostgresMeasurementRepository {
            pool: pool.clone(),
            readiness: super::ReadinessCache::default(),
            readiness_ttl: std::time::Duration::from_millis(1000),
        };

        assert!(!repository.rollups_ready().unwrap());
        repository.mark_rollups_ready().unwrap();
        assert!(
            repository.rollups_ready().unwrap(),
            "the process that finished the backfill must switch over immediately"
        );

        // An operator now expresses a rebuild the way #76 defines it.
        pool.get()
            .unwrap()
            .execute(
                "UPDATE measurement_rollup_state SET backfilled = FALSE WHERE id = 1",
                &[],
            )
            .unwrap();

        assert!(
            repository.rollups_ready().unwrap(),
            "a fresh answer is still considered valid — this is the cache, not a bug"
        );

        std::thread::sleep(std::time::Duration::from_millis(1100));

        assert!(
            !repository.rollups_ready().unwrap(),
            "once the answer expires the same instance must see the rebuild"
        );
    }
}

#[cfg(test)]
mod readiness_cache_tests {
    use super::{READINESS_TTL, ReadinessCache};
    use std::time::{Duration, Instant};

    #[test]
    fn an_empty_cache_holds_no_answer() {
        assert_eq!(
            ReadinessCache::default().get(Instant::now(), READINESS_TTL),
            None
        );
    }

    #[test]
    fn a_stored_answer_is_served_while_it_is_fresh() {
        let cache = ReadinessCache::default();
        let now = Instant::now();
        cache.store(now, true);
        assert_eq!(cache.get(now, READINESS_TTL), Some(true));
        assert_eq!(
            cache.get(
                now + READINESS_TTL - Duration::from_millis(1),
                READINESS_TTL
            ),
            Some(true)
        );
    }

    #[test]
    fn an_expired_answer_is_dropped_in_both_directions() {
        let cache = ReadinessCache::default();
        let now = Instant::now();
        cache.store(now, true);
        assert_eq!(cache.get(now + READINESS_TTL, READINESS_TTL), None);

        // `false` expires too: a completed backfill must become visible without a
        // restart on a process that had only ever seen `false`.
        cache.store(now, false);
        assert_eq!(cache.get(now, READINESS_TTL), Some(false));
        assert_eq!(cache.get(now + READINESS_TTL, READINESS_TTL), None);
    }

    #[test]
    fn a_zero_ttl_always_re_reads() {
        let cache = ReadinessCache::default();
        let now = Instant::now();
        cache.store(now, true);
        assert_eq!(cache.get(now, Duration::ZERO), None);
    }

    #[test]
    fn a_later_store_replaces_the_earlier_one() {
        let cache = ReadinessCache::default();
        let now = Instant::now();
        cache.store(now, false);
        cache.store(now, true);
        assert_eq!(cache.get(now, READINESS_TTL), Some(true));
    }

    #[test]
    fn an_older_observation_never_replaces_a_newer_one() {
        let cache = ReadinessCache::default();
        let now = Instant::now();
        // A read that began before `mark_rollups_ready` and finished after it must
        // not undo the write-through.
        cache.store(now + Duration::from_millis(5), true);
        cache.store(now, false);
        assert_eq!(
            cache.get(now + Duration::from_millis(5), READINESS_TTL),
            Some(true)
        );
    }
}
