use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
use uuid::Uuid;

use super::service::StationAnalyticsService;
use crate::core::application::data_source_update_service::DATA_SOURCE_UPDATE_JOB_TYPE;
use crate::core::domain::channels::channel::Channel;
use crate::core::domain::channels::channel::value_objects as channel_vo;
use crate::core::domain::channels::repository_port::ChannelRepository;
use crate::core::domain::counting_stations::counting_station::CountingStation;
use crate::core::domain::counting_stations::counting_station::value_objects as station_vo;
use crate::core::domain::counting_stations::repository_port::CountingStationRepository;
use crate::core::domain::data_source::data_source::DataSource;
use crate::core::domain::data_source::data_source::value_objects as data_source_vo;
use crate::core::domain::data_source::repository_port::DataSourceRepository;
use crate::core::domain::error::DomainError;
use crate::core::domain::jobs::job::{Job, JobStatus};
use crate::core::domain::jobs::repository_port::JobRepository;
use crate::core::domain::measurements::measurement::Measurement;
use crate::core::domain::measurements::measurement::value_objects as measurement_vo;
use crate::core::domain::measurements::repository_port::{
    BucketGranularity, ChannelBounds, ChannelBucket, ChannelFirst, ChannelHourTotal, ChannelTotal,
    ChannelWeekdayTotal, HourTotal, MeasurementRepository, MonthTotal, TimeBucket, WeekdayTotal,
};
use crate::core::domain::station_analytics::service_port::StationAnalyticsServicePort;
use crate::core::domain::station_analytics::{
    GeoBounds, GraphResolution, GraphTimeframe, MetricKey, MetricWindow, StationsSummaryOverview,
};

const STATION_1: u128 = 0x1;
const STATION_B: u128 = 0x2;
const STATION_C: u128 = 0x3;
const CHANNEL_A1: u128 = 0x11;
const CHANNEL_A2: u128 = 0x12;
const CHANNEL_B1: u128 = 0x13;
const CHANNEL_C1: u128 = 0x14;

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, s).single().unwrap()
}

fn station(id: u128, name: &str, coordinates: Option<(f64, f64)>) -> CountingStation {
    CountingStation {
        id: station_vo::Id(Uuid::from_u128(id)),
        name: station_vo::Name(name.to_string()),
        description: station_vo::Description(format!("{name} description")),
        external_datasource_id: None,
        data_source_id: None,
        coordinates: coordinates.map(|(latitude, longitude)| station_vo::GeoCoordinates {
            latitude,
            longitude,
        }),
        timezone: station_vo::Timezone("Europe/Berlin".to_string()),
        image_asset_id: None,
        image_sha256: None,
        status: station_vo::Status::Active,
    }
}

fn channel(id: u128, station_id: u128, name: &str) -> Channel {
    Channel {
        id: channel_vo::Id(Uuid::from_u128(id)),
        counting_station_id: channel_vo::CountingStationId(Uuid::from_u128(station_id)),
        name: channel_vo::Name(name.to_string()),
        description: channel_vo::Description(String::new()),
        external_datasource_id: None,
    }
}

fn measurement(channel_id: u128, value: i64, when: DateTime<Utc>) -> Measurement {
    Measurement {
        id: measurement_vo::Id(0),
        value: measurement_vo::Value(value),
        channel_id: measurement_vo::ChannelId(Uuid::from_u128(channel_id)),
        timestamp: measurement_vo::Timestamp(when),
        resolution_seconds: measurement_vo::ResolutionSeconds(3600),
        interval_end: None,
    }
}

fn finished_job(id: u128, finished_at: DateTime<Utc>) -> Job {
    let mut job = Job::running(
        Uuid::from_u128(id),
        "Data source update".to_string(),
        DATA_SOURCE_UPDATE_JOB_TYPE.to_string(),
        Uuid::new_v4(),
        finished_at - chrono::Duration::minutes(5),
    );
    job.status = JobStatus::Finished;
    job.finished_at = Some(finished_at);
    job
}

struct MemoryCountingStationRepository {
    stations: Vec<CountingStation>,
}

impl CountingStationRepository for MemoryCountingStationRepository {
    fn save(&self, _station: CountingStation) -> Result<(), DomainError> {
        Ok(())
    }
    fn update(&self, _station: CountingStation) -> Result<(), DomainError> {
        Ok(())
    }
    fn find_by_id(&self, id: station_vo::Id) -> Result<CountingStation, DomainError> {
        self.stations
            .iter()
            .find(|station| station.id == id)
            .cloned()
            .ok_or(DomainError::NotFound(id.0))
    }
    fn find_all(&self) -> Result<Vec<CountingStation>, DomainError> {
        Ok(self.stations.clone())
    }
    fn find_by_external_datasource_id(
        &self,
        _external_id: station_vo::ExternalDatasourceId,
    ) -> Result<Option<CountingStation>, DomainError> {
        Ok(None)
    }
    fn find_filtered(&self, _name: Option<&str>) -> Result<Vec<CountingStation>, DomainError> {
        Ok(self.stations.clone())
    }
}

struct MemoryChannelRepository {
    channels: Vec<Channel>,
}

impl ChannelRepository for MemoryChannelRepository {
    fn save(&self, _channel: Channel) -> Result<(), DomainError> {
        Ok(())
    }
    fn update(&self, _channel: Channel) -> Result<(), DomainError> {
        Ok(())
    }
    fn find_by_id(&self, _id: channel_vo::Id) -> Result<Channel, DomainError> {
        Err(DomainError::NotFound(Uuid::new_v4()))
    }
    fn find_all(&self) -> Result<Vec<Channel>, DomainError> {
        Ok(self.channels.clone())
    }
    fn find_by_counting_station_id(
        &self,
        station_id: channel_vo::CountingStationId,
    ) -> Result<Vec<Channel>, DomainError> {
        Ok(self
            .channels
            .iter()
            .filter(|channel| channel.counting_station_id == station_id)
            .cloned()
            .collect())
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
        Ok(self.channels.clone())
    }
}

/// In-memory measurement repository with UTC (timezone-naive) bucketing that
/// mirrors the Postgres `date_bin` semantics closely enough for the service
/// tests.
struct MemoryMeasurementRepository {
    measurements: Vec<Measurement>,
    /// How often the set-based per-channel daily aggregate ran. Used to assert
    /// the query count of `metric_windows` (8 per distinct timezone).
    sum_daily_by_channel_calls: Arc<AtomicUsize>,
    /// Native bucket width per channel, as the rollup-maintained bounds table
    /// would report it. Absent channels keep an unknown (`None`) width.
    resolutions: BTreeMap<Uuid, i64>,
}

impl MemoryMeasurementRepository {
    fn new(measurements: Vec<Measurement>) -> Self {
        Self {
            measurements,
            sum_daily_by_channel_calls: Arc::new(AtomicUsize::new(0)),
            resolutions: BTreeMap::new(),
        }
    }

    /// Marks the given channels (`(channel id, seconds)`) as having a known
    /// native bucket width.
    fn with_resolutions(mut self, resolutions: &[(u128, i64)]) -> Self {
        self.resolutions = resolutions
            .iter()
            .map(|(channel, seconds)| (Uuid::from_u128(*channel), *seconds))
            .collect();
        self
    }

    fn sum_daily_by_channel_call_count(&self) -> usize {
        self.sum_daily_by_channel_calls.load(Ordering::SeqCst)
    }
    fn in_window(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        channel_ids: &[measurement_vo::ChannelId],
    ) -> impl Iterator<Item = &Measurement> {
        self.measurements.iter().filter(move |m| {
            m.timestamp.0 >= from
                && m.timestamp.0 <= to
                && channel_ids.iter().any(|id| id.0 == m.channel_id.0)
        })
    }

    fn bucket_start(
        timestamp: DateTime<Utc>,
        granularity: BucketGranularity,
        origin: DateTime<Utc>,
        timezone: &str,
    ) -> DateTime<Utc> {
        // Mirrors the real repository: fixed-width buckets align to `origin`,
        // calendar buckets truncate to the local day/week/month/quarter start in
        // the station timezone (`date_trunc`), so the zero-fill grid in graphs.rs
        // lines up with the test buckets.
        let tz: chrono_tz::Tz = timezone.parse().expect("test timezone must be valid");
        match granularity {
            BucketGranularity::Fixed { seconds } => {
                let elapsed = timestamp.signed_duration_since(origin).num_seconds();
                let index = elapsed.div_euclid(seconds);
                origin + chrono::Duration::seconds(index * seconds)
            }
            BucketGranularity::Day => {
                let local = timestamp.with_timezone(&tz);
                let naive = local.date_naive().and_hms_opt(0, 0, 0).unwrap();
                tz.from_local_datetime(&naive)
                    .earliest()
                    .unwrap()
                    .with_timezone(&Utc)
            }
            BucketGranularity::Week => {
                let local = timestamp.with_timezone(&tz);
                let date = local.date_naive()
                    - chrono::Days::new(local.weekday().num_days_from_monday() as u64);
                let naive = date.and_hms_opt(0, 0, 0).unwrap();
                tz.from_local_datetime(&naive)
                    .earliest()
                    .unwrap()
                    .with_timezone(&Utc)
            }
            BucketGranularity::Month => {
                let local = timestamp.with_timezone(&tz);
                let first =
                    chrono::NaiveDate::from_ymd_opt(local.year(), local.month(), 1).unwrap();
                let naive = first.and_hms_opt(0, 0, 0).unwrap();
                tz.from_local_datetime(&naive)
                    .earliest()
                    .unwrap()
                    .with_timezone(&Utc)
            }
            BucketGranularity::Quarter => {
                let local = timestamp.with_timezone(&tz);
                let month = ((local.month() - 1) / 3) * 3 + 1;
                let first = chrono::NaiveDate::from_ymd_opt(local.year(), month, 1).unwrap();
                let naive = first.and_hms_opt(0, 0, 0).unwrap();
                tz.from_local_datetime(&naive)
                    .earliest()
                    .unwrap()
                    .with_timezone(&Utc)
            }
        }
    }
}

impl MeasurementRepository for MemoryMeasurementRepository {
    fn save(&self, _measurement: Measurement) -> Result<(), DomainError> {
        Ok(())
    }
    fn save_batch(&self, _measurements: Vec<Measurement>) -> Result<u64, DomainError> {
        Ok(0)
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
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<i64, DomainError> {
        Ok(self
            .measurements
            .iter()
            .filter(|m| m.timestamp.0 >= from && m.timestamp.0 <= to)
            .filter(|m| channel_ids.contains(&m.channel_id))
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
            .map(|m| m.value.0)
            .sum())
    }

    fn sum_buckets(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        granularity: BucketGranularity,
        origin: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<TimeBucket>, DomainError> {
        let mut map: BTreeMap<DateTime<Utc>, i64> = BTreeMap::new();
        for m in self
            .in_window(from, to, channel_ids)
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            let start = Self::bucket_start(m.timestamp.0, granularity, origin, timezone);
            *map.entry(start).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            .map(|(start, total)| TimeBucket { start, total })
            .collect())
    }

    fn sum_buckets_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        granularity: BucketGranularity,
        origin: DateTime<Utc>,
        timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelBucket>, DomainError> {
        let mut map: BTreeMap<(Uuid, DateTime<Utc>), i64> = BTreeMap::new();
        for m in self
            .in_window(from, to, channel_ids)
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            let start = Self::bucket_start(m.timestamp.0, granularity, origin, timezone);
            *map.entry((m.channel_id.0, start)).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            .map(|((channel_id, start), total)| ChannelBucket {
                channel_id,
                start,
                total,
            })
            .collect())
    }

    fn sum_weekdays(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        _timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<WeekdayTotal>, DomainError> {
        let mut map: BTreeMap<u8, i64> = BTreeMap::new();
        for m in self
            .in_window(from, to, channel_ids)
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            let weekday = (m.timestamp.0.weekday().num_days_from_monday() + 1) as u8;
            *map.entry(weekday).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            // The repository never counts the radar's days; the graphs layer
            // derives them (see `weekday_totals` / `weekday_occurrences`).
            .map(|(weekday, total)| WeekdayTotal {
                weekday,
                total,
                days: 0,
            })
            .collect())
    }

    fn sum_weekdays_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        _timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelWeekdayTotal>, DomainError> {
        let mut map: BTreeMap<(Uuid, u8), i64> = BTreeMap::new();
        for m in self
            .in_window(from, to, channel_ids)
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            let weekday = (m.timestamp.0.weekday().num_days_from_monday() + 1) as u8;
            *map.entry((m.channel_id.0, weekday)).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            .map(|((channel_id, weekday), total)| ChannelWeekdayTotal {
                channel_id,
                weekday,
                total,
            })
            .collect())
    }

    fn sum_hours(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        _timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<HourTotal>, DomainError> {
        let mut map: BTreeMap<u8, i64> = BTreeMap::new();
        for m in self
            .in_window(from, to, channel_ids)
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            let hour = m.timestamp.0.hour() as u8;
            *map.entry(hour).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            .map(|(hour, total)| HourTotal { hour, total })
            .collect())
    }

    fn sum_hours_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        _timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelHourTotal>, DomainError> {
        let mut map: BTreeMap<(Uuid, u8), i64> = BTreeMap::new();
        for m in self
            .in_window(from, to, channel_ids)
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            let hour = m.timestamp.0.hour() as u8;
            *map.entry((m.channel_id.0, hour)).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            .map(|((channel_id, hour), total)| ChannelHourTotal {
                channel_id,
                hour,
                total,
            })
            .collect())
    }
    fn sum_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelTotal>, DomainError> {
        let mut map: BTreeMap<Uuid, i64> = BTreeMap::new();
        for m in self
            .in_window(from, to, channel_ids)
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            *map.entry(m.channel_id.0).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            .map(|(channel_id, total)| ChannelTotal { channel_id, total })
            .collect())
    }

    fn sum_daily_by_channel(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        _timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<ChannelTotal>, DomainError> {
        self.sum_daily_by_channel_calls
            .fetch_add(1, Ordering::SeqCst);
        self.sum_by_channel(from, to, channel_ids, resolution_seconds)
    }

    fn sum_by_month(
        &self,
        timezone: &str,
        channel_ids: &[measurement_vo::ChannelId],
        resolution_seconds: Option<i64>,
    ) -> Result<Vec<MonthTotal>, DomainError> {
        let tz: chrono_tz::Tz = timezone.parse().map_err(|_| {
            DomainError::InvalidQuery(format!("unknown IANA timezone '{timezone}'"))
        })?;
        let mut map: BTreeMap<(i32, u32), i64> = BTreeMap::new();
        for m in self
            .measurements
            .iter()
            .filter(|m| channel_ids.iter().any(|id| id.0 == m.channel_id.0))
            .filter(|m| resolution_seconds.is_none_or(|r| m.resolution_seconds.0 == r))
        {
            let local = m.timestamp.0.with_timezone(&tz);
            *map.entry((local.year(), local.month())).or_insert(0) += m.value.0;
        }
        Ok(map
            .into_iter()
            .map(|((year, month), total)| MonthTotal {
                year,
                month: month as u8,
                total,
            })
            .collect())
    }

    fn earliest_by_channel(
        &self,
        channel_ids: &[measurement_vo::ChannelId],
    ) -> Result<Vec<ChannelFirst>, DomainError> {
        let mut map: BTreeMap<Uuid, DateTime<Utc>> = BTreeMap::new();
        for m in self
            .measurements
            .iter()
            .filter(|m| channel_ids.iter().any(|id| id.0 == m.channel_id.0))
        {
            let entry = map.entry(m.channel_id.0).or_insert(m.timestamp.0);
            *entry = (*entry).min(m.timestamp.0);
        }
        Ok(map
            .into_iter()
            .map(|(channel_id, timestamp)| ChannelFirst {
                channel_id,
                timestamp,
            })
            .collect())
    }

    fn channel_bounds(
        &self,
        channel_ids: &[measurement_vo::ChannelId],
    ) -> Result<Vec<ChannelBounds>, DomainError> {
        // Mirrors the Postgres adapter: one row per channel with rows, carrying
        // the pre-aggregated native width (unknown when the test did not set it).
        let mut bounds: BTreeMap<Uuid, (DateTime<Utc>, DateTime<Utc>)> = BTreeMap::new();
        for m in self
            .measurements
            .iter()
            .filter(|m| channel_ids.iter().any(|id| id.0 == m.channel_id.0))
        {
            let entry = bounds
                .entry(m.channel_id.0)
                .or_insert((m.timestamp.0, m.timestamp.0));
            entry.0 = entry.0.min(m.timestamp.0);
            entry.1 = entry.1.max(m.timestamp.0);
        }
        Ok(bounds
            .into_iter()
            .map(|(channel_id, (first, last))| ChannelBounds {
                channel_id,
                first,
                last,
                resolution_seconds: self.resolutions.get(&channel_id).copied(),
            })
            .collect())
    }
}

struct MemoryJobRepository {
    jobs: Vec<Job>,
}

impl JobRepository for MemoryJobRepository {
    fn insert(&self, _job: Job) -> Result<(), DomainError> {
        Ok(())
    }
    fn acquire(
        &self,
        _job_type: &str,
        _instance_id: Uuid,
        _lock_until: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        Ok(true)
    }
    fn release(&self, _job_type: &str, _instance_id: Uuid) -> Result<(), DomainError> {
        Ok(())
    }
    fn heartbeat(
        &self,
        _id: Uuid,
        _job_type: &str,
        _instance_id: Uuid,
        _at: DateTime<Utc>,
        _lock_until: DateTime<Utc>,
    ) -> Result<JobStatus, DomainError> {
        Ok(JobStatus::Running)
    }
    fn set_finished(&self, _id: Uuid, _finished_at: DateTime<Utc>) -> Result<(), DomainError> {
        Ok(())
    }
    fn set_failed(
        &self,
        _id: Uuid,
        _finished_at: DateTime<Utc>,
        _message: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }
    fn request_cancellation(&self, _id: Uuid) -> Result<(), DomainError> {
        Ok(())
    }
    fn mark_cancelled(&self, _id: Uuid, _finished_at: DateTime<Utc>) -> Result<(), DomainError> {
        Ok(())
    }
    fn update_metadata(
        &self,
        _id: Uuid,
        _key: &str,
        _value: serde_json::Value,
    ) -> Result<(), DomainError> {
        Ok(())
    }
    fn find_by_id(&self, _id: Uuid) -> Result<Option<Job>, DomainError> {
        Ok(None)
    }
    fn find_all(
        &self,
        _job_type: Option<&str>,
        _status: Option<JobStatus>,
    ) -> Result<Vec<Job>, DomainError> {
        Ok(self.jobs.clone())
    }
    fn find_active_by_type(&self, _job_type: &str) -> Result<Vec<Job>, DomainError> {
        Ok(vec![])
    }
    fn find_last_finished_by_type(&self, job_type: &str) -> Result<Option<Job>, DomainError> {
        Ok(self
            .jobs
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

struct MemoryDataSourceRepository {
    data_sources: Vec<DataSource>,
}

impl DataSourceRepository for MemoryDataSourceRepository {
    fn upsert(&self, _data_source: DataSource) -> Result<(), DomainError> {
        Ok(())
    }
    fn find_by_id(&self, _id: data_source_vo::Id) -> Result<Option<DataSource>, DomainError> {
        Ok(None)
    }
    fn find_all(&self) -> Result<Vec<DataSource>, DomainError> {
        Ok(self.data_sources.clone())
    }
    fn delete(&self, _id: data_source_vo::Id) -> Result<(), DomainError> {
        Ok(())
    }
    fn update_imported_until(
        &self,
        _id: data_source_vo::Id,
        _timestamp: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        Ok(())
    }
    fn clear_imported_until(&self, _id: data_source_vo::Id) -> Result<(), DomainError> {
        Ok(())
    }
    fn update_last_updated(
        &self,
        _id: data_source_vo::Id,
        _timestamp: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        Ok(())
    }
}

fn service(
    stations: Vec<CountingStation>,
    channels: Vec<Channel>,
    measurements: Vec<Measurement>,
    jobs: Vec<Job>,
) -> StationAnalyticsService {
    service_with_data_sources(stations, channels, measurements, jobs, vec![])
}

/// Like [`service`] but with a configurable data-source set, so tests can seed
/// per-source `last_updated_at` (the UI's "last updated" source of truth).
fn service_with_data_sources(
    stations: Vec<CountingStation>,
    channels: Vec<Channel>,
    measurements: Vec<Measurement>,
    jobs: Vec<Job>,
    data_sources: Vec<DataSource>,
) -> StationAnalyticsService {
    StationAnalyticsService::new(
        Arc::new(MemoryCountingStationRepository { stations }),
        Arc::new(MemoryChannelRepository { channels }),
        Arc::new(MemoryMeasurementRepository::new(measurements)),
        Arc::new(MemoryJobRepository { jobs }),
        Arc::new(MemoryDataSourceRepository { data_sources }),
    )
}

fn promenade_service(measurements: Vec<Measurement>) -> StationAnalyticsService {
    service(
        vec![station(STATION_1, "Promenade", None)],
        vec![
            channel(CHANNEL_A1, STATION_1, "Northbound"),
            channel(CHANNEL_A2, STATION_1, "Southbound"),
        ],
        measurements,
        vec![],
    )
}

/// The Promenade service with the given per-channel native widths (as the
/// rollup-maintained bounds aggregate would report them).
fn promenade_service_with_resolutions(
    measurements: Vec<Measurement>,
    resolutions: &[(u128, i64)],
) -> StationAnalyticsService {
    StationAnalyticsService::new(
        Arc::new(MemoryCountingStationRepository {
            stations: vec![station(STATION_1, "Promenade", None)],
        }),
        Arc::new(MemoryChannelRepository {
            channels: vec![
                channel(CHANNEL_A1, STATION_1, "Northbound"),
                channel(CHANNEL_A2, STATION_1, "Southbound"),
            ],
        }),
        Arc::new(MemoryMeasurementRepository::new(measurements).with_resolutions(resolutions)),
        Arc::new(MemoryJobRepository { jobs: vec![] }),
        Arc::new(MemoryDataSourceRepository {
            data_sources: vec![],
        }),
    )
}

/// Fixed "now": 2024-01-11 12:00 UTC (Berlin).
fn detail_now() -> DateTime<Utc> {
    utc(2024, 1, 11, 12, 0, 0)
}

fn sum_buckets(series: &[TimeBucket]) -> i64 {
    series.iter().map(|bucket| bucket.total).sum()
}

fn bounds() -> GeoBounds {
    GeoBounds {
        min_latitude: 51.9,
        min_longitude: 7.5,
        max_latitude: 52.0,
        max_longitude: 7.8,
    }
}

// -----------------------------------------------------------------------
// station summaries (sidebar / search)
// -----------------------------------------------------------------------

#[test]
fn summaries_in_bounds_filters_stations_and_counts_channels() {
    let service = service(
        vec![
            station(STATION_1, "A", Some((51.96, 7.63))),
            station(STATION_B, "B", None),
        ],
        vec![
            channel(CHANNEL_A1, STATION_1, "a1"),
            channel(CHANNEL_A2, STATION_1, "a2"),
            channel(CHANNEL_B1, STATION_B, "b1"),
        ],
        vec![],
        vec![],
    );

    let summaries = service
        .summaries(Some(bounds()), utc(2024, 1, 2, 12, 0, 0))
        .unwrap();
    assert_eq!(summaries.len(), 1, "only station A lies inside the bounds");
    let summary = &summaries[0];
    assert_eq!(summary.station.id.0, Uuid::from_u128(STATION_1));
    assert_eq!(summary.station.name.0, "A");
    assert_eq!(summary.channel_count, 2);
}

#[test]
fn summaries_bikes_last_day_sums_only_measurements_inside_the_window() {
    let service = service(
        vec![station(STATION_1, "A", Some((51.96, 7.63)))],
        vec![
            channel(CHANNEL_A1, STATION_1, "a1"),
            channel(CHANNEL_A2, STATION_1, "a2"),
        ],
        vec![
            measurement(CHANNEL_A1, 10, utc(2024, 1, 1, 11, 0, 0)),
            measurement(CHANNEL_A1, 5, utc(2024, 1, 1, 7, 0, 0)),
            measurement(CHANNEL_A1, 100, utc(2023, 12, 31, 11, 0, 0)),
            measurement(CHANNEL_A2, 3, utc(2024, 1, 2, 9, 0, 0)),
        ],
        vec![],
    );
    // now = 2024-01-02 12:00 UTC (Berlin): yesterday is 2024-01-01 local.
    let summaries = service
        .summaries(Some(bounds()), utc(2024, 1, 2, 12, 0, 0))
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].bikes_last_day, 15);
}

#[test]
fn summaries_all_includes_stations_without_coordinates() {
    let service = service(
        vec![
            station(STATION_1, "A", Some((51.96, 7.63))),
            station(STATION_B, "B", None),
        ],
        vec![
            channel(CHANNEL_A1, STATION_1, "a1"),
            channel(CHANNEL_B1, STATION_B, "b1"),
        ],
        vec![],
        vec![],
    );
    let summaries = service.summaries(None, utc(2024, 1, 2, 12, 0, 0)).unwrap();
    assert_eq!(summaries.len(), 2, "all stations are returned");
    let station_b = summaries
        .iter()
        .find(|s| s.station.id.0 == Uuid::from_u128(STATION_B))
        .expect("station B present");
    assert_eq!(station_b.station.coordinates, None);
    assert_eq!(station_b.channel_count, 1);
    assert_eq!(station_b.bikes_last_day, 0, "station B has no measurements");
}

#[test]
fn summaries_per_station_timezone_uses_each_station_local_day() {
    let mut station_c = station(STATION_C, "C", Some((51.99, 7.6)));
    station_c.timezone = station_vo::Timezone("America/New_York".to_string());
    let service = service(
        vec![station(STATION_1, "A", Some((51.96, 7.63))), station_c],
        vec![
            channel(CHANNEL_A1, STATION_1, "a1"),
            channel(CHANNEL_C1, STATION_C, "c1"),
        ],
        vec![
            measurement(CHANNEL_A1, 99, utc(2024, 1, 1, 23, 30, 0)),
            measurement(CHANNEL_C1, 99, utc(2024, 1, 1, 23, 30, 0)),
        ],
        vec![],
    );
    // 2024-01-01T23:30Z is 00:30 on Jan 2 in Berlin (today -> excluded) but
    // 18:30 on Jan 1 in New York (yesterday -> included).
    let summaries = service.summaries(None, utc(2024, 1, 2, 12, 0, 0)).unwrap();
    let by_name: HashMap<_, _> = summaries
        .iter()
        .map(|s| (s.station.name.0.clone(), s.bikes_last_day))
        .collect();
    assert_eq!(by_name.get("A"), Some(&0));
    assert_eq!(by_name.get("C"), Some(&99));
}

#[test]
fn sidebar_shell_returns_only_in_bounds_stations_sorted_by_name() {
    let service = service(
        vec![
            station(STATION_1, "B", Some((51.96, 7.63))),
            station(STATION_B, "A", Some((51.98, 7.6))),
            station(STATION_C, "NoCoords", None),
        ],
        vec![],
        vec![],
        vec![],
    );

    let shell = service.sidebar_shell(bounds()).unwrap();
    assert_eq!(
        shell.iter().map(|s| s.name.0.as_str()).collect::<Vec<_>>(),
        vec!["A", "B"],
        "only positioned in-bounds stations, sorted by name"
    );
    assert!(
        shell.iter().all(|s| s.coordinates.is_some()),
        "stations without coordinates are not in the shell"
    );
}

#[test]
fn sidebar_stats_returns_channel_counts_and_bikes_last_day_per_station() {
    let service = service(
        vec![
            station(STATION_1, "A", Some((51.96, 7.63))),
            station(STATION_B, "B", None),
        ],
        vec![
            channel(CHANNEL_A1, STATION_1, "a1"),
            channel(CHANNEL_A2, STATION_1, "a2"),
            channel(CHANNEL_B1, STATION_B, "b1"),
        ],
        vec![
            measurement(CHANNEL_A1, 10, utc(2024, 1, 1, 11, 0, 0)),
            measurement(CHANNEL_A1, 5, utc(2024, 1, 1, 7, 0, 0)),
            measurement(CHANNEL_A2, 3, utc(2024, 1, 2, 9, 0, 0)),
        ],
        vec![],
    );

    let stats = service
        .sidebar_stats(bounds(), utc(2024, 1, 2, 12, 0, 0))
        .unwrap();
    assert_eq!(stats.len(), 1, "only station A lies inside the bounds");
    assert_eq!(stats[0].station_id, Uuid::from_u128(STATION_1));
    assert_eq!(stats[0].channel_count, 2);
    assert_eq!(stats[0].bikes_last_day, 15);
}

// -----------------------------------------------------------------------
// global summary
// -----------------------------------------------------------------------

#[test]
fn global_summary_returns_global_counts_and_last_update() {
    let service = service(
        vec![station(STATION_1, "A", None), station(STATION_B, "B", None)],
        vec![
            channel(CHANNEL_A1, STATION_1, "a1"),
            channel(CHANNEL_A2, STATION_1, "a2"),
            channel(CHANNEL_B1, STATION_B, "b1"),
        ],
        vec![
            measurement(CHANNEL_A1, 10, utc(2024, 1, 1, 11, 0, 0)),
            measurement(CHANNEL_A1, 5, utc(2024, 1, 1, 7, 0, 0)),
            measurement(CHANNEL_A2, 3, utc(2024, 1, 2, 9, 0, 0)),
        ],
        vec![finished_job(0x31, utc(2024, 1, 2, 10, 0, 0))],
    );
    let summary = service
        .global_summary(utc(2024, 1, 2, 12, 0, 0), false)
        .unwrap();
    assert_eq!(summary.station_count, 2);
    assert_eq!(summary.channel_count, 3);
    assert_eq!(summary.bikes_last_day_total, 15);
    assert_eq!(summary.last_update, Some(utc(2024, 1, 2, 10, 0, 0)));
}

#[test]
fn global_summary_has_no_last_update_without_finished_jobs() {
    let summary = service(vec![], vec![], vec![], vec![])
        .global_summary(utc(2024, 1, 2, 12, 0, 0), false)
        .unwrap();
    assert_eq!(summary.station_count, 0);
    assert_eq!(summary.channel_count, 0);
    assert_eq!(summary.bikes_last_day_total, 0);
    assert_eq!(summary.last_update, None);
}

#[test]
fn global_summary_last_update_prefers_the_newest_per_source_update() {
    // The per-source marker (11:00) outranks the older finished job (10:00): a
    // source that succeeded after the last fully-successful job still counts.
    let mut source = DataSource::new("Münster".to_string(), "provider".to_string());
    source.last_updated_at = Some(utc(2024, 1, 2, 11, 0, 0));
    let service = service_with_data_sources(
        vec![],
        vec![],
        vec![],
        vec![finished_job(0x51, utc(2024, 1, 2, 10, 0, 0))],
        vec![source],
    );
    let summary = service
        .global_summary(utc(2024, 1, 2, 12, 0, 0), false)
        .unwrap();
    assert_eq!(summary.last_update, Some(utc(2024, 1, 2, 11, 0, 0)));
}

#[test]
fn global_summary_last_update_survives_a_failed_job_with_other_sources_ok() {
    // The "never" bug: the single coarse job is FAILED because one city errored,
    // but the other cities imported fine and carry a per-source timestamp, so
    // the header must still show a real "updated" time instead of "never".
    let mut source = DataSource::new("Bonn".to_string(), "provider".to_string());
    source.last_updated_at = Some(utc(2024, 1, 2, 9, 30, 0));
    let service = service_with_data_sources(vec![], vec![], vec![], vec![], vec![source]);
    let summary = service
        .global_summary(utc(2024, 1, 2, 12, 0, 0), false)
        .unwrap();
    assert_eq!(summary.last_update, Some(utc(2024, 1, 2, 9, 30, 0)));
}

// -----------------------------------------------------------------------
// station overview page
// -----------------------------------------------------------------------

#[test]
fn overview_shell_returns_channel_count_and_last_update() {
    let last_update = utc(2024, 1, 11, 6, 0, 0);
    let service = service(
        vec![station(STATION_1, "Promenade", None)],
        vec![
            channel(CHANNEL_A1, STATION_1, "Northbound"),
            channel(CHANNEL_A2, STATION_1, "Southbound"),
        ],
        vec![],
        vec![finished_job(0x51, last_update)],
    );

    let shell = service
        .overview_shell(station_vo::Id(Uuid::from_u128(STATION_1)))
        .unwrap();
    assert_eq!(shell.station.id.0, Uuid::from_u128(STATION_1));
    assert_eq!(shell.channel_count, 2);
    assert_eq!(shell.last_update, Some(last_update));
}

#[test]
fn overview_shell_has_no_last_update_without_finished_jobs() {
    let shell = promenade_service(Vec::new())
        .overview_shell(station_vo::Id(Uuid::from_u128(STATION_1)))
        .unwrap();
    assert_eq!(shell.last_update, None);
    assert_eq!(shell.channel_count, 2);
}

#[test]
fn overview_shell_unknown_station_is_an_error() {
    let result =
        promenade_service(Vec::new()).overview_shell(station_vo::Id(Uuid::from_u128(0x999)));
    assert!(matches!(result, Err(DomainError::NotFound(_))));
}

#[test]
fn overview_stats_metrics_follow_the_station_timezone() {
    let mut ny_station = station(STATION_1, "NY", None);
    ny_station.timezone = station_vo::Timezone("America/New_York".to_string());
    let service = service(
        vec![ny_station],
        vec![channel(CHANNEL_A1, STATION_1, "a1")],
        vec![
            measurement(CHANNEL_A1, 77, utc(2024, 1, 1, 18, 0, 0)),
            measurement(CHANNEL_A1, 33, utc(2024, 1, 1, 2, 0, 0)),
        ],
        vec![],
    );
    // now = 2024-01-02 12:00 UTC = 07:00 EST -> yesterday is 2024-01-01.
    let stats = service
        .detail_overview_stats(
            station_vo::Id(Uuid::from_u128(STATION_1)),
            utc(2024, 1, 2, 12, 0, 0),
            false,
        )
        .unwrap();
    let day = stats
        .metrics
        .iter()
        .find(|window| window.key == MetricKey::LastDay)
        .unwrap();
    assert_eq!(day.current, 77);
    assert_eq!(day.previous, 33);
}

#[test]
fn metric_keys_serialize_to_stable_strings() {
    assert_eq!(MetricKey::LastDay.as_str(), "last_day");
    assert_eq!(MetricKey::Last7Days.as_str(), "last_7_days");
    assert_eq!(MetricKey::LastMonth.as_str(), "last_month");
    assert_eq!(MetricKey::LastYear.as_str(), "last_year");
}

// -----------------------------------------------------------------------
// station detail page
// -----------------------------------------------------------------------

#[test]
fn detail_computes_all_windows() {
    let now = detail_now();
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 12, 0, 0)), // last day
        measurement(CHANNEL_A1, 30, utc(2024, 1, 4, 12, 0, 0)),   // last week
        measurement(CHANNEL_A2, 50, utc(2024, 1, 8, 12, 0, 0)),   // current week (Mon)
        measurement(CHANNEL_A1, 20, utc(2023, 12, 20, 12, 0, 0)), // last 30 days + last year
        measurement(CHANNEL_A1, 10, utc(2024, 1, 5, 12, 0, 0)),   // current year + last week
        measurement(CHANNEL_A1, 5, utc(2023, 6, 15, 12, 0, 0)),   // last year only
    ];
    let service = promenade_service(measurements);
    let id = station_vo::Id(Uuid::from_u128(STATION_1));

    let page = service.detail_page(id, now).unwrap();
    assert_eq!(page.channels.len(), 2);

    let day = service
        .detail_graphs_timeframe(id, GraphTimeframe::Day, None, now, false)
        .unwrap();
    assert_eq!(
        sum_buckets(&day.current),
        100,
        "only the Jan 10 measurement"
    );
    assert!(day.previous.is_empty(), "no data for the day before");

    let week = service
        .detail_graphs_timeframe(id, GraphTimeframe::Week, None, now, false)
        .unwrap();
    assert_eq!(sum_buckets(&week.current), 150, "Jan 8 (Mon) + Jan 10");
    assert_eq!(sum_buckets(&week.previous), 40, "Jan 4 + Jan 5");

    let last_30_days = service
        .detail_graphs_timeframe(id, GraphTimeframe::Last30Days, None, now, false)
        .unwrap();
    assert_eq!(
        sum_buckets(&last_30_days.current),
        210,
        "all but the June 2023 one"
    );
    assert!(
        last_30_days.previous.is_empty(),
        "no data for the 30 days before"
    );

    let year = service
        .detail_graphs_timeframe(id, GraphTimeframe::Year, None, now, false)
        .unwrap();
    assert_eq!(sum_buckets(&year.current), 190, "all 2024 measurements");
    assert_eq!(sum_buckets(&year.previous), 25, "Dec 2023 + Jun 2023");
}

#[test]
fn detail_page_reports_the_coarsest_native_channel_resolution() {
    // Two channels, one hourly and one daily: the station label must use the
    // coarsest width, so the chart never claims a finer bucket than one channel
    // can deliver.
    let service = promenade_service_with_resolutions(
        vec![
            measurement(CHANNEL_A1, 10, utc(2024, 1, 10, 12, 0, 0)),
            measurement(CHANNEL_A2, 20, utc(2024, 1, 10, 0, 0, 0)),
        ],
        &[(CHANNEL_A1, 3600), (CHANNEL_A2, 86400)],
    );
    let page = service
        .detail_page(station_vo::Id(Uuid::from_u128(STATION_1)), detail_now())
        .unwrap();
    assert_eq!(page.resolution_seconds, Some(86_400));
}

#[test]
fn detail_page_without_a_known_resolution_reports_none() {
    // Rollup-unaware/no-width case: the field stays null and the UI keeps every
    // resolution selectable.
    let service = promenade_service(vec![measurement(
        CHANNEL_A1,
        10,
        utc(2024, 1, 10, 12, 0, 0),
    )]);
    let page = service
        .detail_page(station_vo::Id(Uuid::from_u128(STATION_1)), detail_now())
        .unwrap();
    assert_eq!(page.resolution_seconds, None);
}

#[test]
fn detail_graphs_rejects_a_finer_request_but_clamps_the_absent_default() {
    let service = promenade_service_with_resolutions(
        vec![
            measurement(CHANNEL_A1, 10, utc(2024, 1, 8, 0, 0, 0)),
            measurement(CHANNEL_A1, 20, utc(2024, 1, 9, 0, 0, 0)),
            measurement(CHANNEL_A1, 30, utc(2024, 1, 10, 0, 0, 0)),
        ],
        &[(CHANNEL_A1, 86_400), (CHANNEL_A2, 86_400)],
    );
    let id = station_vo::Id(Uuid::from_u128(STATION_1));

    // An explicit hourly request on a daily-only station is an impossible pair:
    // it is rejected, naming the period and the tokens the source can serve,
    // instead of being served as day buckets the picker disables.
    let error = service
        .detail_graphs_timeframe(
            id,
            GraphTimeframe::Week,
            Some(GraphResolution::Hour),
            detail_now(),
            false,
        )
        .expect_err("an hourly week request on a daily source must be rejected");
    match error {
        DomainError::ResolutionUnavailable {
            period,
            resolution,
            supported,
        } => {
            assert_eq!(period, "week");
            assert_eq!(resolution, "hour");
            assert_eq!(supported, vec!["day".to_string()]);
        }
        other => panic!("expected ResolutionUnavailable, got {other:?}"),
    }

    // The absent token keeps the clamp: the week default (hour) still renders
    // as day buckets on this daily source, one bucket per local day.
    let week = service
        .detail_graphs_timeframe(id, GraphTimeframe::Week, None, detail_now(), false)
        .unwrap();
    assert_eq!(week.resolution, Some(GraphResolution::Day));
    assert_eq!(week.current.len(), 3);
    assert_eq!(sum_buckets(&week.current), 60);

    // A coarser explicit request is untouched: it is one of the period's slots
    // and the source can serve it.
    let week = service
        .detail_graphs_timeframe(
            id,
            GraphTimeframe::Week,
            Some(GraphResolution::Day),
            detail_now(),
            false,
        )
        .unwrap();
    assert_eq!(week.resolution, Some(GraphResolution::Day));
}

#[test]
fn detail_graphs_without_a_known_resolution_keeps_the_requested_width() {
    let service = promenade_service(vec![measurement(
        CHANNEL_A1,
        10,
        utc(2024, 1, 10, 12, 0, 0),
    )]);
    let graphs = service
        .detail_graphs_timeframe(
            station_vo::Id(Uuid::from_u128(STATION_1)),
            GraphTimeframe::Week,
            Some(GraphResolution::Hour),
            detail_now(),
            false,
        )
        .unwrap();
    // No clamping (unknown width) and the payload reports the effective width.
    assert_eq!(graphs.resolution, Some(GraphResolution::Hour));
}

#[test]
fn detail_computes_previous_periods_for_day_and_last_30_days() {
    let now = detail_now();
    let measurements = vec![
        // Previous day: 2024-01-09 local = [2024-01-08T23:00Z, 2024-01-09T23:00Z).
        measurement(CHANNEL_A1, 3, utc(2024, 1, 9, 12, 0, 0)),
        // Previous 30 days: 2023-11-12 .. 2023-12-11 local.
        measurement(CHANNEL_A1, 4, utc(2023, 12, 1, 12, 0, 0)),
    ];
    let service = promenade_service(measurements);
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let day = service
        .detail_graphs_timeframe(id, GraphTimeframe::Day, None, now, false)
        .unwrap();
    let last_30_days = service
        .detail_graphs_timeframe(id, GraphTimeframe::Last30Days, None, now, false)
        .unwrap();

    assert!(day.current.is_empty());
    assert_eq!(sum_buckets(&day.previous), 3);
    assert_eq!(sum_buckets(&last_30_days.current), 3);
    assert_eq!(sum_buckets(&last_30_days.previous), 4);

    let day_a = day
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A1))
        .unwrap();
    assert!(day_a.current.is_empty());
    assert_eq!(sum_buckets(&day_a.previous), 3);
    let thirty_a = last_30_days
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A1))
        .unwrap();
    assert_eq!(sum_buckets(&thirty_a.current), 3);
    assert_eq!(sum_buckets(&thirty_a.previous), 4);
}

#[test]
fn detail_computes_monthly_totals() {
    let now = detail_now();
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 12, 0, 0)),
        measurement(CHANNEL_A1, 20, utc(2023, 12, 20, 12, 0, 0)),
        measurement(CHANNEL_A2, 5, utc(2023, 12, 21, 12, 0, 0)),
        measurement(CHANNEL_A1, 7, utc(2023, 6, 15, 12, 0, 0)),
    ];
    let monthly = promenade_service(measurements)
        .detail_monthly(station_vo::Id(Uuid::from_u128(STATION_1)), now)
        .unwrap();
    assert_eq!(
        monthly,
        vec![
            MonthTotal {
                year: 2023,
                month: 6,
                total: 7
            },
            MonthTotal {
                year: 2023,
                month: 12,
                total: 25
            },
            MonthTotal {
                year: 2024,
                month: 1,
                total: 100
            },
        ],
        "local calendar month grouping, ascending by year then month"
    );
}

#[test]
fn detail_resolutions_bucket_by_hour_and_day() {
    let now = detail_now();
    let measurements = vec![
        measurement(CHANNEL_A1, 1, utc(2024, 1, 8, 5, 0, 0)),
        measurement(CHANNEL_A1, 2, utc(2024, 1, 8, 6, 0, 0)),
        measurement(CHANNEL_A1, 4, utc(2024, 1, 8, 7, 0, 0)),
        measurement(CHANNEL_A1, 10, utc(2023, 12, 19, 23, 0, 0)),
        measurement(CHANNEL_A1, 20, utc(2023, 12, 20, 23, 0, 0)),
        measurement(CHANNEL_A1, 100, utc(2022, 12, 31, 23, 0, 0)),
        measurement(CHANNEL_A1, 200, utc(2023, 1, 1, 23, 0, 0)),
    ];
    let service = promenade_service(measurements);
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let week = service
        .detail_graphs_timeframe(id, GraphTimeframe::Week, None, now, false)
        .unwrap();
    let last_30_days = service
        .detail_graphs_timeframe(id, GraphTimeframe::Last30Days, None, now, false)
        .unwrap();
    let year = service
        .detail_graphs_timeframe(id, GraphTimeframe::Year, None, now, false)
        .unwrap();

    let week_starts: Vec<i64> = week.current.iter().map(|b| b.start.timestamp()).collect();
    assert_eq!(
        week_starts,
        vec![
            utc(2024, 1, 8, 5, 0, 0).timestamp(),
            utc(2024, 1, 8, 6, 0, 0).timestamp(),
            utc(2024, 1, 8, 7, 0, 0).timestamp(),
        ],
        "current week buckets are one hour apart"
    );

    let thirty_day_starts: Vec<i64> = last_30_days
        .current
        .iter()
        .map(|b| b.start.timestamp())
        .collect();
    assert_eq!(
        thirty_day_starts,
        vec![
            utc(2023, 12, 19, 23, 0, 0).timestamp(),
            utc(2023, 12, 20, 23, 0, 0).timestamp(),
            utc(2024, 1, 7, 23, 0, 0).timestamp(),
        ],
        "last 30 days buckets are one day apart"
    );
    let thirty_day_diffs: Vec<i64> = thirty_day_starts
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    assert!(
        thirty_day_diffs.iter().all(|diff| diff % 86_400 == 0),
        "last 30 days buckets are aligned to whole local days (no zero-filling)"
    );

    let last_year_starts: Vec<i64> = year.previous.iter().map(|b| b.start.timestamp()).collect();
    assert_eq!(
        &last_year_starts[..2],
        &[
            utc(2022, 12, 31, 23, 0, 0).timestamp(),
            utc(2023, 1, 1, 23, 0, 0).timestamp(),
        ],
        "last year buckets align to the previous year's local midnights"
    );
    let last_year_diffs: Vec<i64> = last_year_starts
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    assert!(
        last_year_diffs.iter().all(|diff| diff % 86_400 == 0),
        "last year buckets are aligned to whole local days"
    );
}

#[test]
fn detail_current_week_has_no_future_buckets() {
    let now = detail_now();
    let measurements = vec![measurement(CHANNEL_A1, 7, utc(2024, 1, 8, 6, 0, 0))];
    let week = promenade_service(measurements)
        .detail_graphs_timeframe(
            station_vo::Id(Uuid::from_u128(STATION_1)),
            GraphTimeframe::Week,
            None,
            now,
            false,
        )
        .unwrap();
    assert_eq!(week.current.len(), 1);
    assert_eq!(sum_buckets(&week.current), 7);
}

#[test]
fn detail_per_channel_series_and_pie() {
    let now = detail_now();
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 12, 0, 0)), // last day
        measurement(CHANNEL_A2, 50, utc(2024, 1, 8, 12, 0, 0)),   // current week
        measurement(CHANNEL_A1, 20, utc(2023, 12, 20, 12, 0, 0)), // last 30 days
    ];
    let last_30_days = promenade_service(measurements)
        .detail_graphs_timeframe(
            station_vo::Id(Uuid::from_u128(STATION_1)),
            GraphTimeframe::Last30Days,
            None,
            now,
            false,
        )
        .unwrap();

    assert_eq!(last_30_days.per_channel.len(), 2, "both channels have data");
    let a = last_30_days
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A1))
        .unwrap();
    let b = last_30_days
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A2))
        .unwrap();
    assert_eq!(sum_buckets(&a.current), 120, "100 + 20 over 30 days");
    assert_eq!(sum_buckets(&b.current), 50);

    let pie = &last_30_days.channel_pie;
    assert_eq!(pie.len(), 2);
    let by_id: HashMap<_, _> = pie.iter().map(|c| (c.channel_id, c.total)).collect();
    assert_eq!(by_id[&Uuid::from_u128(CHANNEL_A1)], 120);
    assert_eq!(by_id[&Uuid::from_u128(CHANNEL_A2)], 50);
}

#[test]
fn detail_per_channel_weekday_radar_follows_the_station_timezone() {
    let now = detail_now();
    // 2024-01-10 and 2023-12-20 are both Wednesdays in Europe/Berlin.
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 12, 0, 0)),
        measurement(CHANNEL_A1, 20, utc(2023, 12, 20, 12, 0, 0)),
        measurement(CHANNEL_A2, 50, utc(2024, 1, 8, 12, 0, 0)), // Monday
    ];
    let last_30_days = promenade_service(measurements)
        .detail_graphs_timeframe(
            station_vo::Id(Uuid::from_u128(STATION_1)),
            GraphTimeframe::Last30Days,
            None,
            now,
            false,
        )
        .unwrap();

    let a = last_30_days
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A1))
        .unwrap();
    let b = last_30_days
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A2))
        .unwrap();

    let by_weekday_a: HashMap<_, _> = a
        .weekday_radar
        .iter()
        .map(|w| (w.weekday, w.total))
        .collect();
    assert_eq!(by_weekday_a.len(), 1, "both A measurements are Wednesdays");
    assert_eq!(by_weekday_a.get(&3), Some(&120));
    assert_eq!(b.weekday_radar.len(), 1);
    assert_eq!(b.weekday_radar[0].weekday, 1, "Monday");
    assert_eq!(b.weekday_radar[0].total, 50);
}

#[test]
fn detail_weekday_radar_aggregates_over_last_30_days() {
    let now = detail_now();
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 12, 0, 0)), // Wed (3)
        measurement(CHANNEL_A1, 20, utc(2023, 12, 20, 12, 0, 0)), // Wed (3)
        measurement(CHANNEL_A1, 30, utc(2024, 1, 4, 12, 0, 0)),   // Thu (4)
        measurement(CHANNEL_A2, 50, utc(2024, 1, 8, 12, 0, 0)),   // Mon (1)
        measurement(CHANNEL_A1, 10, utc(2024, 1, 5, 12, 0, 0)),   // Fri (5)
    ];
    let last_30_days = promenade_service(measurements)
        .detail_graphs_timeframe(
            station_vo::Id(Uuid::from_u128(STATION_1)),
            GraphTimeframe::Last30Days,
            None,
            now,
            false,
        )
        .unwrap();

    let radar = &last_30_days.weekday_radar;
    let by_weekday: HashMap<_, _> = radar.iter().map(|w| (w.weekday, w.total)).collect();
    assert_eq!(by_weekday[&1], 50, "Monday");
    assert_eq!(by_weekday[&3], 120, "Wednesday");
    assert_eq!(by_weekday[&4], 30, "Thursday");
    assert_eq!(by_weekday[&5], 10, "Friday");
    assert_eq!(radar.len(), 4, "only weekdays with data");

    // #106: the radar keeps the sum, but every entry names how many local days
    // it aggregates, so a rider-facing figure can divide by it. Two Wednesdays
    // carry the 120 above — the key-fact box prints 60 bikes per Wednesday.
    let by_days: HashMap<_, _> = radar.iter().map(|w| (w.weekday, w.days)).collect();
    assert_eq!(by_days[&3], 2, "two Wednesdays contributed to the 120");
    assert_eq!(by_days[&1], 1, "one Monday");
    assert_eq!(by_days[&4], 1, "one Thursday");
    assert_eq!(by_days[&5], 1, "one Friday");
    let busiest = radar.iter().max_by_key(|w| w.total).unwrap();
    assert_eq!(busiest.weekday, 3);
    assert_eq!(
        busiest.total / i64::from(busiest.days),
        60,
        "the busiest weekday is 60 bikes per Wednesday, not the 120 sum"
    );
}

#[test]
fn detail_previous_and_hour_radars_are_computed() {
    let now = detail_now();
    // Last complete day (Berlin) = 2024-01-10; the day before = 2024-01-09.
    let measurements = vec![
        // Current day: Wed 2024-01-10, 09:00 Berlin (08:00 UTC).
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 8, 0, 0)),
        // Previous day: Tue 2024-01-09, 21:00 Berlin (20:00 UTC).
        measurement(CHANNEL_A2, 50, utc(2024, 1, 9, 20, 0, 0)),
    ];
    let day = promenade_service(measurements)
        .detail_graphs_timeframe(
            station_vo::Id(Uuid::from_u128(STATION_1)),
            GraphTimeframe::Day,
            None,
            now,
            false,
        )
        .unwrap();

    let current_weekdays: HashMap<_, _> = day
        .weekday_radar
        .iter()
        .map(|w| (w.weekday, w.total))
        .collect();
    assert_eq!(current_weekdays[&3], 100, "Wednesday (current day)");
    let previous_weekdays: HashMap<_, _> = day
        .weekday_radar_previous
        .iter()
        .map(|w| (w.weekday, w.total))
        .collect();
    assert_eq!(previous_weekdays[&2], 50, "Tuesday (previous day)");

    // The in-memory mock folds by UTC hour.
    let by_hour: HashMap<_, _> = day.hourly.iter().map(|h| (h.hour, h.total)).collect();
    assert_eq!(by_hour[&8], 100);
    let by_hour_previous: HashMap<_, _> = day
        .hourly_previous
        .iter()
        .map(|h| (h.hour, h.total))
        .collect();
    assert_eq!(by_hour_previous[&20], 50);

    let a = day
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A1))
        .unwrap();
    assert_eq!(a.weekday_radar[0].weekday, 3);
    assert!(a.weekday_radar_previous.is_empty());
    assert_eq!(a.hourly[0].hour, 8);
    assert!(a.hourly_previous.is_empty());

    let b = day
        .per_channel
        .iter()
        .find(|s| s.channel_id == Uuid::from_u128(CHANNEL_A2))
        .unwrap();
    assert!(b.weekday_radar.is_empty());
    assert_eq!(b.weekday_radar_previous[0].weekday, 2);
    assert!(b.hourly.is_empty());
    assert_eq!(b.hourly_previous[0].hour, 20);
}

#[test]
fn detail_unknown_station_is_an_error() {
    let result = promenade_service(Vec::new())
        .detail_page(station_vo::Id(Uuid::from_u128(0x999)), detail_now());
    assert!(matches!(result, Err(DomainError::NotFound(_))));
}

#[test]
fn detail_station_without_channels_returns_empty_graphs() {
    let service = service(
        vec![station(STATION_1, "Promenade", None)],
        vec![],
        vec![],
        vec![],
    );
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let page = service.detail_page(id, detail_now()).unwrap();
    assert!(page.channels.is_empty());
    let day = service
        .detail_graphs_timeframe(id, GraphTimeframe::Day, None, detail_now(), false)
        .unwrap();
    assert!(day.current.is_empty());
    assert!(day.per_channel.is_empty());
    assert!(day.channel_pie.is_empty());
    let monthly = service.detail_monthly(id, detail_now()).unwrap();
    assert!(monthly.is_empty());
}

#[test]
fn detail_overview_stats_returns_all_time_total_and_metrics() {
    let now = detail_now();
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 12, 0, 0)), // last day
        measurement(CHANNEL_A1, 20, utc(2023, 12, 20, 12, 0, 0)), // previous month
        measurement(CHANNEL_A1, 7, utc(2023, 6, 15, 12, 0, 0)),   // previous year
    ];
    let stats = promenade_service(measurements)
        .detail_overview_stats(station_vo::Id(Uuid::from_u128(STATION_1)), now, false)
        .unwrap();
    assert_eq!(stats.total_bikes, 127, "sum over the whole history");
    assert_eq!(stats.metrics.len(), 4);
    let day = stats
        .metrics
        .iter()
        .find(|window| window.key == MetricKey::LastDay)
        .unwrap();
    assert_eq!(day.current, 100);
}

#[test]
fn graph_timeframe_keys_roundtrip() {
    for timeframe in GraphTimeframe::ALL {
        assert_eq!(
            GraphTimeframe::from_key(timeframe.as_str()),
            Some(timeframe)
        );
    }
    assert_eq!(GraphTimeframe::Day.as_str(), "day");
    assert_eq!(GraphTimeframe::Week.as_str(), "week");
    assert_eq!(GraphTimeframe::Last30Days.as_str(), "last_30_days");
    assert_eq!(GraphTimeframe::Year.as_str(), "year");
    assert_eq!(GraphTimeframe::from_key("nope"), None);
}

// -----------------------------------------------------------------------
// station-summary page
// -----------------------------------------------------------------------

/// Fixed "now": 2024-01-11 12:00 UTC = 13:00 Berlin (CET).
fn summary_now() -> DateTime<Utc> {
    utc(2024, 1, 11, 12, 0, 0)
}

/// Default fixture: A (id 1) + B (id 2) inside the bounds, C outside.
fn default_summary_service(measurements: Vec<Measurement>) -> StationAnalyticsService {
    service(
        summary_fixture_stations(),
        summary_fixture_channels(),
        measurements,
        vec![],
    )
}

/// The stations of [`default_summary_service`]: A and B inside [`bounds`], C
/// outside.
fn summary_fixture_stations() -> Vec<CountingStation> {
    vec![
        station(STATION_1, "A", Some((51.96, 7.63))),
        station(STATION_B, "B", Some((51.94, 7.6))),
        station(STATION_C, "C", Some((50.0, 5.0))),
    ]
}

/// The channels of [`default_summary_service`]: two on A, one each on B and C.
fn summary_fixture_channels() -> Vec<Channel> {
    vec![
        channel(CHANNEL_A1, STATION_1, "a1"),
        channel(CHANNEL_A2, STATION_1, "a2"),
        channel(CHANNEL_B1, STATION_B, "b1"),
        channel(CHANNEL_C1, STATION_C, "c1"),
    ]
}

/// [`default_summary_service`] with the given per-channel native widths (as the
/// rollup-maintained bounds aggregate would report them).
fn summary_service_with_resolutions(
    measurements: Vec<Measurement>,
    resolutions: &[(u128, i64)],
) -> StationAnalyticsService {
    StationAnalyticsService::new(
        Arc::new(MemoryCountingStationRepository {
            stations: summary_fixture_stations(),
        }),
        Arc::new(MemoryChannelRepository {
            channels: summary_fixture_channels(),
        }),
        Arc::new(MemoryMeasurementRepository::new(measurements).with_resolutions(resolutions)),
        Arc::new(MemoryJobRepository { jobs: vec![] }),
        Arc::new(MemoryDataSourceRepository {
            data_sources: vec![],
        }),
    )
}

fn metric_of(summary: &StationsSummaryOverview, key: MetricKey) -> &MetricWindow {
    summary
        .metrics
        .iter()
        .find(|metric| metric.key == key)
        .expect("metric present")
}

#[test]
fn stations_summary_filters_by_bounds_and_counts_channels() {
    let service = default_summary_service(Vec::new());
    let page = service
        .stations_summary_page(bounds(), summary_now())
        .unwrap();

    assert_eq!(page.stations.len(), 2, "A and B are inside the bounds");
    let by_id: HashMap<_, _> = page
        .stations
        .iter()
        .map(|s| (s.id, s.channel_count))
        .collect();
    assert_eq!(by_id.get(&Uuid::from_u128(STATION_1)), Some(&2));
    assert_eq!(by_id.get(&Uuid::from_u128(STATION_B)), Some(&1));

    let overview = service
        .stations_summary_overview(bounds(), &[], summary_now(), false)
        .unwrap();
    assert_eq!(overview.channel_count, 3, "all included channels");
    assert_eq!(overview.metrics.len(), 4);
    assert_eq!(
        overview.total_bikes, 0,
        "no measurements, no all-time total"
    );
}

#[test]
fn stations_summary_keeps_disabled_stations_in_the_list_but_excludes_them_from_aggregation() {
    let service = default_summary_service(Vec::new());
    let exclude = [station_vo::Id(Uuid::from_u128(STATION_1))];

    let page = service
        .stations_summary_page(bounds(), summary_now())
        .unwrap();
    // A is still rendered (so the map can gray it out) …
    assert_eq!(page.stations.len(), 2);
    assert!(
        page.stations
            .iter()
            .any(|s| s.id == Uuid::from_u128(STATION_1))
    );

    // … but its channels are excluded from the aggregation.
    let overview = service
        .stations_summary_overview(bounds(), &exclude, summary_now(), false)
        .unwrap();
    assert_eq!(overview.channel_count, 1, "only station B's channel");
}

#[test]
fn stations_summary_page_reports_the_coarsest_native_resolution_across_the_selection() {
    // A mixed selection: station A ingests hourly, station B daily. The shell
    // reports the coarsest width, exactly the one the graphs clamp to.
    let service = summary_service_with_resolutions(
        vec![
            measurement(CHANNEL_A1, 10, utc(2024, 1, 10, 12, 0, 0)),
            measurement(CHANNEL_B1, 5, utc(2024, 1, 10, 13, 0, 0)),
        ],
        &[(CHANNEL_A1, 3600), (CHANNEL_B1, 86_400)],
    );

    let page = service
        .stations_summary_page(bounds(), summary_now())
        .unwrap();
    assert_eq!(page.resolution_seconds, Some(86_400));

    // A bounds window that only covers the hourly station narrows it back down.
    let hourly_only = GeoBounds {
        min_latitude: 51.95,
        min_longitude: 7.61,
        max_latitude: 52.0,
        max_longitude: 7.8,
    };
    let page = service
        .stations_summary_page(hourly_only, summary_now())
        .unwrap();
    assert_eq!(page.stations.len(), 1, "only station A lies inside");
    assert_eq!(page.resolution_seconds, Some(3600));

    // Without a rollup width the shell stays unknown: the dialog keeps every
    // level selectable (today's behaviour).
    let page = default_summary_service(Vec::new())
        .stations_summary_page(bounds(), summary_now())
        .unwrap();
    assert_eq!(page.resolution_seconds, None);
}

#[test]
fn stations_summary_aggregates_all_four_metrics_across_stations() {
    let measurements = vec![
        measurement(CHANNEL_A1, 10, utc(2024, 1, 10, 12, 0, 0)),
        measurement(CHANNEL_B1, 5, utc(2024, 1, 10, 13, 0, 0)),
        measurement(CHANNEL_A2, 3, utc(2024, 1, 4, 12, 0, 0)),
        measurement(CHANNEL_B1, 2, utc(2023, 12, 15, 12, 0, 0)),
        measurement(CHANNEL_A1, 50, utc(2023, 6, 15, 12, 0, 0)),
        measurement(CHANNEL_A2, 100, utc(2022, 6, 15, 12, 0, 0)),
    ];
    let overview = default_summary_service(measurements)
        .stations_summary_overview(bounds(), &[], summary_now(), false)
        .unwrap();

    assert_eq!(metric_of(&overview, MetricKey::LastDay).current, 15);
    assert_eq!(metric_of(&overview, MetricKey::Last7Days).current, 18);
    assert_eq!(metric_of(&overview, MetricKey::LastMonth).current, 2);
    assert_eq!(metric_of(&overview, MetricKey::LastYear).current, 52);
}

#[test]
fn stations_summary_aggregates_per_station_graphs_and_station_pie() {
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 8, 12, 0, 0)),
        measurement(CHANNEL_A2, 20, utc(2024, 1, 9, 12, 0, 0)),
        measurement(CHANNEL_B1, 50, utc(2024, 1, 8, 13, 0, 0)),
    ];
    let week = default_summary_service(measurements)
        .stations_summary_graphs_timeframe(
            bounds(),
            &[],
            GraphTimeframe::Week,
            None,
            summary_now(),
            false,
        )
        .unwrap();

    assert_eq!(sum_buckets(&week.current), 170, "aggregate current week");
    let pie: HashMap<_, _> = week
        .station_pie
        .iter()
        .map(|total| (total.station_id, total.total))
        .collect();
    assert_eq!(pie.get(&Uuid::from_u128(STATION_1)), Some(&120));
    assert_eq!(pie.get(&Uuid::from_u128(STATION_B)), Some(&50));
    assert_eq!(week.per_station.len(), 2);
    assert_eq!(week.per_station[0].station_id, Uuid::from_u128(STATION_1));
    assert_eq!(sum_buckets(&week.per_station[0].current), 120);
    assert_eq!(week.per_station[1].station_id, Uuid::from_u128(STATION_B));
    assert_eq!(sum_buckets(&week.per_station[1].current), 50);
    let radar_total: i64 = week.weekday_radar.iter().map(|w| w.total).sum();
    assert_eq!(radar_total, 170);
}

#[test]
fn stations_summary_per_station_weekday_radar_folds_each_station_buckets() {
    let measurements = vec![
        measurement(CHANNEL_A1, 10, utc(2024, 1, 8, 12, 0, 0)), // Mon
        measurement(CHANNEL_A1, 30, utc(2024, 1, 10, 12, 0, 0)), // Wed
        measurement(CHANNEL_B1, 7, utc(2024, 1, 8, 12, 0, 0)),  // Mon
    ];
    let week = default_summary_service(measurements)
        .stations_summary_graphs_timeframe(
            bounds(),
            &[],
            GraphTimeframe::Week,
            None,
            summary_now(),
            false,
        )
        .unwrap();

    let a_radar = &week.per_station[0].weekday_radar;
    let by_weekday: HashMap<_, _> = a_radar.iter().map(|w| (w.weekday, w.total)).collect();
    assert_eq!(by_weekday.get(&1), Some(&10), "Monday");
    assert_eq!(by_weekday.get(&3), Some(&30), "Wednesday");
}

#[test]
fn stations_summary_computes_previous_and_hour_radars() {
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 8, 0, 0)), // current week
        measurement(CHANNEL_B1, 50, utc(2024, 1, 2, 20, 0, 0)),  // previous week
    ];
    let week = default_summary_service(measurements)
        .stations_summary_graphs_timeframe(
            bounds(),
            &[],
            GraphTimeframe::Week,
            None,
            summary_now(),
            false,
        )
        .unwrap();

    let current_weekdays: HashMap<_, _> = week
        .weekday_radar
        .iter()
        .map(|w| (w.weekday, w.total))
        .collect();
    assert_eq!(current_weekdays[&3], 100, "Wednesday (current week)");
    let previous_weekdays: HashMap<_, _> = week
        .weekday_radar_previous
        .iter()
        .map(|w| (w.weekday, w.total))
        .collect();
    assert_eq!(previous_weekdays[&2], 50, "Tuesday (previous week)");

    let by_hour: HashMap<_, _> = week.hourly.iter().map(|h| (h.hour, h.total)).collect();
    assert_eq!(by_hour[&8], 100);
    let by_hour_previous: HashMap<_, _> = week
        .hourly_previous
        .iter()
        .map(|h| (h.hour, h.total))
        .collect();
    assert_eq!(by_hour_previous[&20], 50);

    let a = week
        .per_station
        .iter()
        .find(|s| s.station_id == Uuid::from_u128(STATION_1))
        .unwrap();
    assert_eq!(a.weekday_radar[0].weekday, 3);
    assert!(a.weekday_radar_previous.is_empty());
    assert_eq!(a.hourly[0].hour, 8);
    assert!(a.hourly_previous.is_empty());

    let b = week
        .per_station
        .iter()
        .find(|s| s.station_id == Uuid::from_u128(STATION_B))
        .unwrap();
    assert!(b.weekday_radar.is_empty());
    assert_eq!(b.weekday_radar_previous[0].weekday, 2);
    assert!(b.hourly.is_empty());
    assert_eq!(b.hourly_previous[0].hour, 20);
}

#[test]
fn stations_summary_computes_monthly_totals_over_the_union() {
    let measurements = vec![
        measurement(CHANNEL_A1, 100, utc(2024, 1, 10, 12, 0, 0)),
        measurement(CHANNEL_B1, 25, utc(2023, 12, 15, 12, 0, 0)),
    ];
    let service = default_summary_service(measurements);
    let monthly = service
        .stations_summary_monthly(bounds(), &[], summary_now(), false)
        .unwrap();
    assert_eq!(
        monthly,
        vec![
            MonthTotal {
                year: 2023,
                month: 12,
                total: 25
            },
            MonthTotal {
                year: 2024,
                month: 1,
                total: 100
            },
        ]
    );
    let overview = service
        .stations_summary_overview(bounds(), &[], summary_now(), false)
        .unwrap();
    assert_eq!(overview.total_bikes, 125);
}

#[test]
fn stations_summary_monthly_excludes_new_stations() {
    let service = default_summary_service(vec![
        // Station A is established: it already existed before the previous year
        // (an earliest measurement in December 2022, before the year's start in
        // Berlin) and keeps reporting through `now`.
        measurement(CHANNEL_A1, 1, utc(2022, 12, 31, 22, 0, 0)),
        measurement(CHANNEL_A1, 10, utc(2022, 12, 31, 23, 0, 0)),
        measurement(CHANNEL_A1, 100, utc(2024, 1, 11, 12, 0, 0)),
        // Station B is new: a single mid-window measurement.
        measurement(CHANNEL_B1, 500, utc(2024, 1, 10, 12, 0, 0)),
    ]);
    let now = summary_now();

    let plain = service
        .stations_summary_monthly(bounds(), &[], now, false)
        .unwrap();
    let filtered = service
        .stations_summary_monthly(bounds(), &[], now, true)
        .unwrap();

    assert_eq!(
        plain,
        vec![
            MonthTotal {
                year: 2022,
                month: 12,
                total: 1
            },
            MonthTotal {
                year: 2023,
                month: 1,
                total: 10
            },
            MonthTotal {
                year: 2024,
                month: 1,
                total: 600
            },
        ],
        "A + B"
    );
    assert_eq!(
        filtered,
        vec![
            MonthTotal {
                year: 2022,
                month: 12,
                total: 1
            },
            MonthTotal {
                year: 2023,
                month: 1,
                total: 10
            },
            MonthTotal {
                year: 2024,
                month: 1,
                total: 100
            },
        ],
        "B (a new station) is dropped from the monthly chart"
    );
}

#[test]
fn stations_summary_empty_bounds_returns_empty_stations_and_graphs() {
    let empty_bounds = GeoBounds {
        min_latitude: 55.0,
        min_longitude: 10.0,
        max_latitude: 56.0,
        max_longitude: 11.0,
    };
    let service = default_summary_service(Vec::new());

    let page = service
        .stations_summary_page(empty_bounds, summary_now())
        .unwrap();
    assert!(page.stations.is_empty());

    let overview = service
        .stations_summary_overview(empty_bounds, &[], summary_now(), false)
        .unwrap();
    assert_eq!(overview.channel_count, 0);
    assert_eq!(overview.total_bikes, 0);
    assert!(
        overview
            .metrics
            .iter()
            .all(|m| m.current == 0 && m.previous == 0)
    );

    let week = service
        .stations_summary_graphs_timeframe(
            empty_bounds,
            &[],
            GraphTimeframe::Week,
            None,
            summary_now(),
            false,
        )
        .unwrap();
    assert!(week.current.is_empty());
    assert!(week.per_station.is_empty());

    let monthly = service
        .stations_summary_monthly(empty_bounds, &[], summary_now(), false)
        .unwrap();
    assert!(monthly.is_empty());
}

#[test]
fn stations_summary_last_update_comes_from_the_newest_finished_job() {
    let older = finished_job(0x61, utc(2024, 1, 10, 8, 0, 0));
    let newer = finished_job(0x62, utc(2024, 1, 11, 8, 0, 0));
    let service = service(
        vec![station(STATION_1, "A", Some((51.96, 7.63)))],
        vec![channel(CHANNEL_A1, STATION_1, "a1")],
        vec![],
        vec![older, newer],
    );
    let page = service
        .stations_summary_page(bounds(), summary_now())
        .unwrap();
    assert_eq!(page.last_update, Some(utc(2024, 1, 11, 8, 0, 0)));
}

#[test]
fn stations_summary_propagates_invalid_timezone() {
    let mut bad = station(STATION_1, "A", Some((51.96, 7.63)));
    bad.timezone = station_vo::Timezone("Not/AZone".to_string());
    let service = service(
        vec![bad],
        vec![channel(CHANNEL_A1, STATION_1, "a1")],
        vec![],
        vec![],
    );
    let result = service.stations_summary_overview(bounds(), &[], summary_now(), false);
    assert!(matches!(result, Err(DomainError::InvalidQuery(_))));
}

// -----------------------------------------------------------------------
// shared helpers
// -----------------------------------------------------------------------

#[test]
fn graph_windows_rejects_invalid_timezone_via_detail() {
    let mut bad = station(STATION_1, "Promenade", None);
    bad.timezone = station_vo::Timezone("Not/AZone".to_string());
    let service = service(
        vec![bad],
        vec![channel(CHANNEL_A1, STATION_1, "a1")],
        vec![],
        vec![],
    );
    let result = service.detail_graphs_timeframe(
        station_vo::Id(Uuid::from_u128(STATION_1)),
        GraphTimeframe::Week,
        None,
        detail_now(),
        false,
    );
    assert!(matches!(result, Err(DomainError::InvalidQuery(_))));
}

// -----------------------------------------------------------------------
// Bike-Trends: exclude_new_stations (full-window coverage)
// -----------------------------------------------------------------------

#[test]
fn detail_overview_stats_marks_a_new_station() {
    let now = detail_now();
    let service = promenade_service(vec![measurement(
        CHANNEL_A1,
        100,
        utc(2024, 1, 10, 12, 0, 0),
    )]);
    let id = station_vo::Id(Uuid::from_u128(STATION_1));

    // Without the setting the trend is reported normally (is_new = false).
    let plain = service.detail_overview_stats(id, now, false).unwrap();
    assert!(plain.metrics.iter().all(|metric| !metric.is_new));

    // With the setting on, a single recent measurement does not cover any whole
    // current + previous window, so every metric is flagged "new".
    let filtered = service.detail_overview_stats(id, now, true).unwrap();
    assert!(
        filtered.metrics.iter().all(|metric| metric.is_new),
        "a single mid-window measurement has no like-for-like baseline"
    );
}

#[test]
fn detail_overview_stats_marks_a_station_without_any_measurements_as_new() {
    let now = detail_now();
    // A station that exists (with channels) but has never reported a single
    // measurement: there is no baseline at all (earliest = None), so every
    // metric is flagged "new" and the totals stay zero with the setting on.
    let service = promenade_service(Vec::new());
    let id = station_vo::Id(Uuid::from_u128(STATION_1));

    let plain = service.detail_overview_stats(id, now, false).unwrap();
    assert!(plain.metrics.iter().all(|metric| !metric.is_new));
    assert!(plain.metrics.iter().all(|metric| metric.current == 0));

    let filtered = service.detail_overview_stats(id, now, true).unwrap();
    assert!(
        filtered.metrics.iter().all(|metric| metric.is_new),
        "a station with no measurements at all has no like-for-like baseline"
    );
    assert!(filtered.metrics.iter().all(|metric| metric.current == 0));
}

#[test]
fn stations_summary_overview_skips_stations_without_any_measurements() {
    // Stations A and B (both inside the bounds) have channels but zero
    // measurements: with the setting on there is no baseline, so both are
    // skipped and every metric stays at zero.
    let service = default_summary_service(Vec::new());
    let now = summary_now();

    let plain = service
        .stations_summary_overview(bounds(), &[], now, false)
        .unwrap();
    let filtered = service
        .stations_summary_overview(bounds(), &[], now, true)
        .unwrap();

    for key in [
        MetricKey::LastDay,
        MetricKey::Last7Days,
        MetricKey::LastMonth,
        MetricKey::LastYear,
    ] {
        assert_eq!(metric_of(&plain, key).current, 0);
        assert_eq!(metric_of(&filtered, key).current, 0);
    }
}

#[test]
fn detail_overview_stats_not_new_when_the_station_predates_the_windows() {
    let now = detail_now();
    // A station that already existed before every metric's comparison window
    // (earliest measurement before the year-before-previous start) is not "new",
    // even though it only reports a couple of times.
    let service = promenade_service(vec![
        measurement(CHANNEL_A1, 100, utc(2021, 12, 31, 22, 0, 0)),
        // 22:00 is just inside the previous local day's closed window (which ends
        // one microsecond before 23:00).
        measurement(CHANNEL_A1, 200, utc(2024, 1, 10, 22, 0, 0)),
    ]);
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let stats = service.detail_overview_stats(id, now, true).unwrap();
    assert!(
        stats.metrics.iter().all(|metric| !metric.is_new),
        "a station introduced before the windows is not treated as new"
    );
}

#[test]
fn stations_summary_overview_excludes_new_stations_like_for_like() {
    let service = default_summary_service(vec![
        // Station A is "established": first measurement two years back, last
        // inside the previous local day -> covers every metric window.
        measurement(CHANNEL_A1, 100, utc(2022, 1, 1, 0, 0, 0)),
        measurement(CHANNEL_A1, 200, utc(2024, 1, 10, 22, 0, 0)),
        // Station B is "new": a single mid-window measurement.
        measurement(CHANNEL_B1, 500, utc(2024, 1, 10, 12, 0, 0)),
    ]);
    let now = summary_now();

    let plain = service
        .stations_summary_overview(bounds(), &[], now, false)
        .unwrap();
    let filtered = service
        .stations_summary_overview(bounds(), &[], now, true)
        .unwrap();

    assert_eq!(metric_of(&plain, MetricKey::LastDay).current, 700, "A + B");
    assert_eq!(
        metric_of(&filtered, MetricKey::LastDay).current,
        200,
        "B (a new station) is dropped from the day trend"
    );
    assert_eq!(
        plain.total_bikes, filtered.total_bikes,
        "the all-time total stays factual and is not filtered"
    );
}

#[test]
fn stations_summary_graphs_exclude_new_stations() {
    let service = default_summary_service(vec![
        // Station A is established: it already existed before the previous local
        // day (earliest measurement before the day's start), with data at each
        // day's start (23:00) and just inside each day's end (22:00, because the
        // day window closes at 22:59:59.999999).
        measurement(CHANNEL_A1, 1, utc(2024, 1, 8, 22, 0, 0)), // earliest, establishes A
        measurement(CHANNEL_A1, 100, utc(2024, 1, 8, 23, 0, 0)), // previous day start
        measurement(CHANNEL_A1, 50, utc(2024, 1, 9, 22, 0, 0)), // previous day end
        measurement(CHANNEL_A1, 150, utc(2024, 1, 9, 23, 0, 0)), // current day start
        measurement(CHANNEL_A1, 200, utc(2024, 1, 10, 22, 0, 0)), // current day end
        // Station B is new: a single mid-window measurement.
        measurement(CHANNEL_B1, 500, utc(2024, 1, 10, 12, 0, 0)),
    ]);
    let now = summary_now();

    let plain = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Day, None, now, false)
        .unwrap();
    let filtered = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Day, None, now, true)
        .unwrap();

    assert_eq!(sum_buckets(&plain.current), 850, "A (350) + B (500)");
    assert_eq!(plain.per_station.len(), 2);
    assert_eq!(
        sum_buckets(&filtered.current),
        350,
        "only A is like-for-like"
    );
    assert_eq!(filtered.per_station.len(), 1);
    assert_eq!(
        filtered.per_station[0].station_id,
        Uuid::from_u128(STATION_1),
        "B is dropped from the aggregate and the per-station series"
    );
    assert_eq!(
        sum_buckets(&filtered.previous),
        150,
        "A's previous day (100 + 50)"
    );
}

#[test]
fn established_stations_with_a_stale_last_measurement_are_not_dropped() {
    // Regression: the current week window ends at `now`. A station's latest
    // measurement can legitimately lag `now` by more than one resolution
    // interval (the importer never lands exactly on `now`, and a seeded stack
    // goes stale as the wall clock moves on). Requiring a measurement within
    // one interval of `now` wrongly dropped EVERY established station and
    // emptied all the graphs; only a station that was actually built mid-window
    // (no data before the previous week's start) counts as "new".
    let service = default_summary_service(vec![
        // A is established: it already existed before the previous week
        // (earliest measurement before the week's start) and reports through
        // the current week — but its latest measurement is ~2 days old.
        measurement(CHANNEL_A1, 1, utc(2023, 12, 31, 22, 0, 0)), // earliest, establishes A
        measurement(CHANNEL_A1, 100, utc(2023, 12, 31, 23, 0, 0)), // prev week start
        measurement(CHANNEL_A1, 50, utc(2024, 1, 7, 22, 0, 0)),  // prev week end
        measurement(CHANNEL_A1, 150, utc(2024, 1, 7, 23, 0, 0)), // current week start
        measurement(CHANNEL_A1, 200, utc(2024, 1, 9, 12, 0, 0)), // stale latest
        // B is genuinely new: only mid-week data, nothing in the previous week.
        measurement(CHANNEL_B1, 500, utc(2024, 1, 9, 12, 0, 0)),
    ]);
    let now = summary_now();

    let plain = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Week, None, now, false)
        .unwrap();
    let filtered = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Week, None, now, true)
        .unwrap();

    assert_eq!(sum_buckets(&plain.current), 850, "A (350) + B (500)");
    assert_eq!(
        sum_buckets(&filtered.current),
        350,
        "A's current week (150 + 200) stays even with a stale latest measurement"
    );
    assert_eq!(filtered.per_station.len(), 1);
    assert_eq!(
        filtered.per_station[0].station_id,
        Uuid::from_u128(STATION_1),
        "only the genuinely-new station B is dropped"
    );
    assert_eq!(
        sum_buckets(&filtered.previous),
        150,
        "A's previous week (100 + 50)"
    );
}

#[test]
fn stations_summary_graphs_keep_a_station_with_no_current_week_data() {
    // The current (still-running) week may not have any data yet — e.g. the
    // import has not arrived, or a seeded stack went stale as the wall clock
    // moved on. A station that already existed before the previous week is
    // established, so it must not be dropped just because the incomplete
    // current week is empty for it; only a genuinely new station (no data
    // before the previous week's start) is dropped.
    let service = default_summary_service(vec![
        // A: existed before the previous week, full previous week, nothing in
        // the current week.
        measurement(CHANNEL_A1, 1, utc(2023, 12, 31, 22, 0, 0)), // earliest, establishes A
        measurement(CHANNEL_A1, 100, utc(2023, 12, 31, 23, 0, 0)), // prev week start
        measurement(CHANNEL_A1, 50, utc(2024, 1, 7, 22, 0, 0)),  // prev week end
        // B: genuinely new, data only mid-current-week, no previous week.
        measurement(CHANNEL_B1, 500, utc(2024, 1, 9, 12, 0, 0)),
    ]);
    let now = summary_now();

    let plain = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Week, None, now, false)
        .unwrap();
    let filtered = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Week, None, now, true)
        .unwrap();

    assert_eq!(
        sum_buckets(&plain.current),
        500,
        "only B has current-week data"
    );
    assert_eq!(plain.per_station.len(), 2);

    // With the setting on, the new station B is dropped, but A is kept for the
    // like-for-like previous overlay even though the current week is empty for it.
    assert_eq!(filtered.per_station.len(), 1);
    assert_eq!(
        filtered.per_station[0].station_id,
        Uuid::from_u128(STATION_1),
        "A is established via the whole previous week"
    );
    assert_eq!(
        sum_buckets(&filtered.current),
        0,
        "A has no current-week data yet, so the current series is empty"
    );
    assert_eq!(
        sum_buckets(&filtered.previous),
        150,
        "A's previous week (100 + 50) is still overlaid"
    );
}

#[test]
fn global_summary_excludes_new_stations_from_the_last_day_total() {
    let service = service(
        vec![station(STATION_1, "A", None), station(STATION_B, "B", None)],
        vec![
            channel(CHANNEL_A1, STATION_1, "a1"),
            channel(CHANNEL_B1, STATION_B, "b1"),
        ],
        vec![
            // A is established: it already existed before the comparison day
            // (earliest measurement before the day-before's start), with a
            // measurement just inside the last day's end.
            measurement(CHANNEL_A1, 1, utc(2024, 1, 8, 22, 0, 0)),
            measurement(CHANNEL_A1, 100, utc(2024, 1, 8, 23, 0, 0)),
            measurement(CHANNEL_A1, 200, utc(2024, 1, 10, 22, 0, 0)),
            // B is new: a single mid-window measurement.
            measurement(CHANNEL_B1, 500, utc(2024, 1, 10, 12, 0, 0)),
        ],
        vec![],
    );
    let now = utc(2024, 1, 11, 12, 0, 0);

    let plain = service.global_summary(now, false).unwrap();
    let filtered = service.global_summary(now, true).unwrap();
    assert_eq!(plain.bikes_last_day_total, 700);
    assert_eq!(
        filtered.bikes_last_day_total, 200,
        "the new station B is dropped from the header total"
    );
    assert_eq!(
        plain.station_count, filtered.station_count,
        "the station count stays factual"
    );
}

#[test]
fn detail_custom_range_groups_by_range_length() {
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    // A "now" after every custom range below, so the current window is complete.
    let now = utc(2027, 1, 1, 0, 0, 0);
    let custom = |measurements: Vec<Measurement>, from: DateTime<Utc>, to: DateTime<Utc>| {
        promenade_service(measurements)
            .detail_graphs_custom(id, from, to, None, now, false)
            .unwrap()
    };
    let diffs = |series: &[TimeBucket]| -> Vec<i64> {
        series
            .windows(2)
            .map(|w| (w[1].start - w[0].start).num_seconds())
            .collect()
    };

    // <= 24h → 15-minute buckets.
    let m: Vec<Measurement> = (0..6u32)
        .flat_map(|h| {
            [0u32, 15, 30, 45]
                .into_iter()
                .map(|minute| measurement(CHANNEL_A1, 1, utc(2023, 1, 1, h, minute, 0)))
                .collect::<Vec<_>>()
        })
        .collect();
    let g = custom(m, utc(2023, 1, 1, 0, 0, 0), utc(2023, 1, 1, 6, 0, 0));
    assert_eq!(g.current.len(), 24, "one 15-minute bucket per quarter hour");
    assert!(diffs(&g.current).iter().all(|d| *d == 900));

    // <= 48h → 1-hour buckets.
    let m: Vec<Measurement> = (0..48u32)
        .map(|h| {
            measurement(
                CHANNEL_A1,
                1,
                utc(2023, 1, 1, 0, 0, 0) + chrono::Duration::hours(h as i64),
            )
        })
        .collect();
    let g = custom(m, utc(2023, 1, 1, 0, 0, 0), utc(2023, 1, 3, 0, 0, 0));
    assert_eq!(g.current.len(), 48, "one hour bucket per hour");
    assert!(diffs(&g.current).iter().all(|d| *d == 3600));

    // <= 30d → 1-day buckets.
    let m: Vec<Measurement> = (0..10u32)
        .map(|d| {
            measurement(
                CHANNEL_A1,
                1,
                utc(2023, 1, 1, 0, 0, 0) + chrono::Duration::days(d as i64),
            )
        })
        .collect();
    let g = custom(m, utc(2023, 1, 1, 0, 0, 0), utc(2023, 1, 10, 0, 0, 0));
    assert_eq!(g.current.len(), 10, "one day bucket per day");
    assert!(diffs(&g.current).iter().all(|d| *d == 86_400));

    // <= 90d → 1-week buckets (Monday-aligned in the station timezone).
    let m: Vec<Measurement> = (0..8u32)
        .map(|w| {
            measurement(
                CHANNEL_A1,
                1,
                utc(2023, 1, 2, 0, 0, 0) + chrono::Duration::days((w * 7) as i64),
            )
        })
        .collect();
    let g = custom(m, utc(2023, 1, 2, 0, 0, 0), utc(2023, 2, 26, 0, 0, 0));
    assert_eq!(g.current.len(), 8, "one week bucket per week");
    assert_eq!(
        g.current[0].start,
        utc(2023, 1, 1, 23, 0, 0),
        "Monday-aligned week start in the station timezone"
    );

    // <= 2y → 1-month buckets (calendar-aligned).
    let m: Vec<Measurement> = vec![
        measurement(CHANNEL_A1, 1, utc(2023, 1, 10, 0, 0, 0)),
        measurement(CHANNEL_A1, 1, utc(2023, 2, 10, 0, 0, 0)),
        measurement(CHANNEL_A1, 1, utc(2023, 3, 10, 0, 0, 0)),
        measurement(CHANNEL_A1, 1, utc(2023, 4, 10, 0, 0, 0)),
    ];
    let g = custom(m, utc(2023, 1, 1, 0, 0, 0), utc(2023, 4, 30, 0, 0, 0));
    assert_eq!(g.current.len(), 4, "one month bucket per month");
    assert_eq!(
        g.current[0].start,
        utc(2022, 12, 31, 23, 0, 0),
        "month-aligned start in the station timezone"
    );
    assert_eq!(
        g.current[3].start,
        utc(2023, 3, 31, 22, 0, 0),
        "month-aligned last (summer time)"
    );

    // > 2y → 1-quarter buckets (calendar-aligned), zero-filled to the whole
    // selected range (Q1 2020 .. Q1 2023).
    let m: Vec<Measurement> = vec![
        measurement(CHANNEL_A1, 1, utc(2020, 1, 15, 0, 0, 0)),
        measurement(CHANNEL_A1, 1, utc(2020, 4, 15, 0, 0, 0)),
        measurement(CHANNEL_A1, 1, utc(2020, 7, 15, 0, 0, 0)),
        measurement(CHANNEL_A1, 1, utc(2020, 10, 15, 0, 0, 0)),
        measurement(CHANNEL_A1, 1, utc(2021, 1, 15, 0, 0, 0)),
    ];
    let g = custom(m, utc(2020, 1, 1, 0, 0, 0), utc(2023, 1, 1, 0, 0, 0));
    assert_eq!(
        g.current.len(),
        13,
        "one quarter bucket per quarter of the selected range"
    );
    assert_eq!(
        g.current[0].start,
        utc(2019, 12, 31, 23, 0, 0),
        "quarter-aligned start in the station timezone"
    );
    assert_eq!(
        g.current[4].start,
        utc(2020, 12, 31, 23, 0, 0),
        "quarter-aligned start of Q1 2021"
    );
    assert_eq!(
        g.current[12].start,
        utc(2022, 12, 31, 23, 0, 0),
        "quarter-aligned start of Q1 2023"
    );
    assert_eq!(g.current[8].total, 0, "an empty quarter renders as 0");
    assert_eq!(
        sum_buckets(&g.current),
        5,
        "zero-fill does not change totals"
    );
}

#[test]
fn detail_custom_range_zero_fills_empty_buckets() {
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let now = utc(2027, 1, 1, 0, 0, 0);
    // Data only in January and August; the months in between have no traffic.
    let m: Vec<Measurement> = vec![
        measurement(CHANNEL_A1, 10, utc(2024, 1, 15, 0, 0, 0)),
        measurement(CHANNEL_A1, 5, utc(2024, 8, 15, 0, 0, 0)),
    ];
    let g = promenade_service(m)
        .detail_graphs_custom(
            id,
            utc(2024, 1, 1, 0, 0, 0),
            utc(2024, 8, 31, 0, 0, 0),
            None,
            now,
            false,
        )
        .unwrap();

    assert_eq!(
        g.current.len(),
        8,
        "every month of the selected range is drawn, not only months with data"
    );
    assert_eq!(
        g.current[0],
        TimeBucket {
            start: utc(2023, 12, 31, 23, 0, 0),
            total: 10,
        },
        "January is zero-filled in as the first bucket"
    );
    assert_eq!(g.current[1].total, 0, "February renders as 0");
    assert_eq!(g.current[6].total, 0, "July renders as 0");
    assert_eq!(
        g.current[7],
        TimeBucket {
            start: utc(2024, 7, 31, 22, 0, 0),
            total: 5,
        },
        "August keeps its total"
    );
    assert_eq!(
        sum_buckets(&g.current),
        15,
        "zero-fill does not change totals"
    );
    assert_eq!(g.per_channel.len(), 1, "only the channel with data is kept");
    assert_eq!(
        g.per_channel[0].current.len(),
        8,
        "the per-channel series is zero-filled to the whole period too"
    );
}

#[test]
fn detail_custom_range_has_no_previous_period_and_wide_radars() {
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let now = utc(2027, 1, 1, 0, 0, 0);
    let m: Vec<Measurement> = vec![
        measurement(CHANNEL_A1, 10, utc(2023, 1, 10, 12, 0, 0)), // Wed
        measurement(CHANNEL_A2, 5, utc(2023, 2, 20, 12, 0, 0)),  // Mon
    ];
    let g = promenade_service(m)
        .detail_graphs_custom(
            id,
            utc(2023, 1, 1, 0, 0, 0),
            utc(2023, 5, 1, 0, 0, 0),
            None,
            now,
            false,
        )
        .unwrap();

    assert_eq!(
        sum_buckets(&g.current),
        15,
        "both channels over the custom range"
    );
    assert!(
        g.previous.is_empty(),
        "a custom range has no previous period"
    );
    assert!(g.weekday_radar_previous.is_empty());
    assert!(g.hourly_previous.is_empty());
    // Wide (month) buckets: the weekday radar still reflects the raw measurements.
    let radar_total: i64 = g.weekday_radar.iter().map(|w| w.total).sum();
    assert_eq!(radar_total, 15);
    assert!(g.per_channel.iter().all(|c| {
        c.previous.is_empty() && c.weekday_radar_previous.is_empty() && c.hourly_previous.is_empty()
    }));
}

#[test]
fn stations_summary_custom_range_aggregates_without_previous() {
    let now = utc(2027, 1, 1, 0, 0, 0);
    let m: Vec<Measurement> = vec![
        measurement(CHANNEL_A1, 100, utc(2023, 1, 10, 12, 0, 0)),
        measurement(CHANNEL_B1, 50, utc(2023, 2, 20, 12, 0, 0)),
    ];
    let g = default_summary_service(m)
        .stations_summary_graphs_custom(
            bounds(),
            &[],
            utc(2023, 1, 1, 0, 0, 0),
            utc(2023, 5, 1, 0, 0, 0),
            None,
            now,
            false,
        )
        .unwrap();

    assert_eq!(
        sum_buckets(&g.current),
        150,
        "both stations over the custom range"
    );
    assert!(
        g.previous.is_empty(),
        "a custom range has no previous period"
    );
    assert_eq!(g.per_station.len(), 2);
    assert!(g.per_station.iter().all(|s| s.previous.is_empty()));
}

#[test]
fn detail_custom_range_rejects_an_inverted_range() {
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let now = utc(2027, 1, 1, 0, 0, 0);
    let result = promenade_service(vec![]).detail_graphs_custom(
        id,
        utc(2023, 5, 1, 0, 0, 0),
        utc(2023, 1, 1, 0, 0, 0),
        None,
        now,
        false,
    );
    assert!(result.is_err(), "from after to is rejected");
}

#[test]
fn detail_custom_range_exclude_new_stations_checks_only_the_current_window() {
    let id = station_vo::Id(Uuid::from_u128(STATION_1));
    let now = utc(2027, 1, 1, 0, 0, 0);
    // A single mid-window measurement: the station does not cover the whole
    // custom range, so with the Bike-Trends setting it is "new".
    let m = vec![measurement(CHANNEL_A1, 5, utc(2023, 3, 1, 12, 0, 0))];
    let g = promenade_service(m)
        .detail_graphs_custom(
            id,
            utc(2023, 1, 1, 0, 0, 0),
            utc(2023, 5, 1, 0, 0, 0),
            None,
            now,
            true,
        )
        .unwrap();
    assert!(
        g.is_new,
        "the station lacks full coverage of the custom window"
    );
    // The detail page never filters its own series — it only reports `is_new`
    // (the summary page is the one that drops non-established stations).
    assert_eq!(sum_buckets(&g.current), 5, "its own data is still shown");
    assert!(g.previous.is_empty());
}

#[test]
fn stations_summary_custom_range_exclude_new_stations_filters_new_stations() {
    let now = utc(2027, 1, 1, 0, 0, 0);
    // A is established: it already existed before the custom window (earliest
    // measurement before the range's start), with data at both bounds; B is new
    // (a single mid-window measurement).
    let m: Vec<Measurement> = vec![
        measurement(CHANNEL_A1, 1, utc(2022, 12, 31, 22, 0, 0)),
        measurement(CHANNEL_A1, 10, utc(2023, 1, 1, 0, 0, 0)),
        measurement(CHANNEL_A1, 20, utc(2023, 5, 1, 0, 0, 0)),
        measurement(CHANNEL_B1, 50, utc(2023, 3, 1, 12, 0, 0)),
    ];
    let plain = default_summary_service(m.clone())
        .stations_summary_graphs_custom(
            bounds(),
            &[],
            utc(2023, 1, 1, 0, 0, 0),
            utc(2023, 5, 1, 0, 0, 0),
            None,
            now,
            false,
        )
        .unwrap();
    let filtered = default_summary_service(m)
        .stations_summary_graphs_custom(
            bounds(),
            &[],
            utc(2023, 1, 1, 0, 0, 0),
            utc(2023, 5, 1, 0, 0, 0),
            None,
            now,
            true,
        )
        .unwrap();

    assert_eq!(
        plain.per_station.len(),
        2,
        "all stations without the filter"
    );
    assert_eq!(
        filtered.per_station.len(),
        1,
        "the new station B is dropped"
    );
    assert_eq!(sum_buckets(&filtered.current), 30, "only A is aggregated");
}

#[test]
fn stations_summary_graphs_keep_an_established_station_despite_data_loss_at_the_year_end() {
    // Regression: a station that already existed before the previous year (its
    // earliest measurement predates the year's start) is kept even when a data
    // loss leaves a gap at the end of the previous year. The old rule required
    // measurements through the window's end, which wrongly dropped every
    // established station whose counter was offline for a few data points.
    let service = default_summary_service(vec![
        // A is established: earliest before the previous year's start, data in
        // the previous year (but stops in October — a data loss at the year's
        // end) and data in the current year.
        measurement(CHANNEL_A1, 100, utc(2022, 12, 31, 22, 0, 0)),
        measurement(CHANNEL_A1, 50, utc(2023, 10, 1, 12, 0, 0)),
        measurement(CHANNEL_A1, 200, utc(2024, 1, 10, 12, 0, 0)),
        // B is new: only current-year data, nothing before this year.
        measurement(CHANNEL_B1, 500, utc(2024, 1, 10, 12, 0, 0)),
    ]);
    let now = summary_now();

    let plain = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Year, None, now, false)
        .unwrap();
    let filtered = service
        .stations_summary_graphs_timeframe(bounds(), &[], GraphTimeframe::Year, None, now, true)
        .unwrap();

    assert_eq!(
        plain.per_station.len(),
        2,
        "both stations without the filter"
    );
    assert_eq!(
        filtered.per_station.len(),
        1,
        "A is kept despite the data loss; only B is dropped"
    );
    assert_eq!(
        filtered.per_station[0].station_id,
        Uuid::from_u128(STATION_1),
        "A is established because it predates the previous year"
    );
    assert_eq!(
        sum_buckets(&filtered.current),
        200,
        "A's current-year series is still drawn"
    );
    assert_eq!(
        sum_buckets(&filtered.previous),
        50,
        "A's previous-year series keeps what it has"
    );
}

#[test]
fn stations_summary_overview_keeps_an_established_station_despite_data_loss_at_the_year_end() {
    // Regression for the overview "last year" metric: a station that already
    // existed before the year-before-previous is kept even though its previous
    // year data stops mid-year (data loss), instead of zeroing the trend.
    let service = default_summary_service(vec![
        // A is established for the year metric: earliest before the
        // year-before-previous start, previous-year data stopping mid-year.
        measurement(CHANNEL_A1, 100, utc(2021, 12, 31, 22, 0, 0)),
        measurement(CHANNEL_A1, 50, utc(2023, 6, 1, 12, 0, 0)),
        // B is new: only recent data.
        measurement(CHANNEL_B1, 500, utc(2024, 1, 10, 12, 0, 0)),
    ]);
    let now = summary_now();

    let plain = service
        .stations_summary_overview(bounds(), &[], now, false)
        .unwrap();
    let filtered = service
        .stations_summary_overview(bounds(), &[], now, true)
        .unwrap();

    assert_eq!(
        metric_of(&plain, MetricKey::LastYear).current,
        50,
        "A's previous-year total without the filter"
    );
    assert_eq!(
        metric_of(&filtered, MetricKey::LastYear).current,
        50,
        "A is kept for the year-over-year trend despite the data loss; B is dropped"
    );
}

#[test]
fn stations_summary_custom_range_with_no_included_stations_is_empty() {
    let now = utc(2027, 1, 1, 0, 0, 0);
    let empty = GeoBounds {
        min_latitude: 0.0,
        min_longitude: 0.0,
        max_latitude: 0.001,
        max_longitude: 0.001,
    };
    let g = default_summary_service(vec![])
        .stations_summary_graphs_custom(
            empty,
            &[],
            utc(2023, 1, 1, 0, 0, 0),
            utc(2023, 5, 1, 0, 0, 0),
            None,
            now,
            false,
        )
        .unwrap();
    assert!(g.current.is_empty());
    assert!(g.per_station.is_empty());
    assert!(g.station_pie.is_empty());
}

// -----------------------------------------------------------------------
// read-path query counts (plan 164, workstream D)
// -----------------------------------------------------------------------

/// Groups the given channels by station, the shape `metric_windows` expects.
fn channels_by_station(channels: &[Channel]) -> HashMap<Uuid, Vec<Channel>> {
    let mut map: HashMap<Uuid, Vec<Channel>> = HashMap::new();
    for channel in channels {
        map.entry(channel.counting_station_id.0)
            .or_default()
            .push(channel.clone());
    }
    map
}

#[test]
fn metric_windows_issues_eight_queries_for_a_single_timezone_group() {
    let stations = vec![
        station(STATION_1, "A", None),
        station(STATION_B, "B", None),
        station(STATION_C, "C", None),
    ];
    let channels = vec![
        channel(CHANNEL_A1, STATION_1, "a1"),
        channel(CHANNEL_A2, STATION_1, "a2"),
        channel(CHANNEL_B1, STATION_B, "b1"),
        channel(CHANNEL_C1, STATION_C, "c1"),
    ];
    // Only station A has data: the group query still runs once for all three.
    let repository = MemoryMeasurementRepository::new(vec![measurement(
        CHANNEL_A1,
        42,
        utc(2024, 1, 10, 10, 0, 0),
    )]);

    let metrics = super::metrics::metric_windows(
        &repository,
        &stations,
        &channels_by_station(&channels),
        detail_now(),
        false,
    )
    .unwrap();

    // Four metric windows x (current, previous) aggregate queries, independent
    // of the station count.
    assert_eq!(repository.sum_daily_by_channel_call_count(), 8);
    // The per-station totals are still accumulated correctly.
    let last_day = metrics
        .iter()
        .find(|window| window.key == MetricKey::LastDay)
        .expect("LastDay is always present");
    assert_eq!(last_day.current, 42);
}

#[test]
fn metric_windows_issues_eight_queries_per_distinct_timezone() {
    let mut berlin_1 = station(STATION_1, "A", None);
    berlin_1.timezone = station_vo::Timezone("Europe/Berlin".to_string());
    let mut berlin_2 = station(STATION_B, "B", None);
    berlin_2.timezone = station_vo::Timezone("Europe/Berlin".to_string());
    let mut utc_station = station(STATION_C, "C", None);
    utc_station.timezone = station_vo::Timezone("UTC".to_string());
    let stations = vec![berlin_1, berlin_2, utc_station];

    let channels = vec![
        channel(CHANNEL_A1, STATION_1, "a1"),
        channel(CHANNEL_B1, STATION_B, "b1"),
        channel(CHANNEL_C1, STATION_C, "c1"),
    ];
    let repository = MemoryMeasurementRepository::new(vec![]);

    super::metrics::metric_windows(
        &repository,
        &stations,
        &channels_by_station(&channels),
        detail_now(),
        false,
    )
    .unwrap();

    // Two timezone groups -> two times the eight window queries.
    assert_eq!(repository.sum_daily_by_channel_call_count(), 16);
}

#[test]
fn metric_windows_skips_stations_without_channels_without_querying() {
    let stations = vec![station(STATION_1, "A", None)];
    let repository = MemoryMeasurementRepository::new(vec![]);

    let metrics = super::metrics::metric_windows(
        &repository,
        &stations,
        &HashMap::new(),
        detail_now(),
        false,
    )
    .unwrap();

    assert_eq!(repository.sum_daily_by_channel_call_count(), 0);
    assert!(metrics.iter().all(|window| window.current == 0));
}
