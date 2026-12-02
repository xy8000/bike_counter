//! Application service computing all station analytics aggregations for the BFF
//! endpoints: the per-station summaries (sidebar/search), the whole-system
//! global summary (header), the per-station overview page, and the per-card
//! sub-resources of the station detail and station-summary pages (page shell,
//! overview card, per-timeframe graphs, monthly totals).
//!
//! This file only orchestrates: it fetches stations/channels, builds the id
//! maps and assembles the payloads. The heavy aggregation lives in
//! [`super::metrics`] (the four overview metrics) and [`super::graphs`] (the
//! bucketed time-series graphs).

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;

use crate::core::domain::channels::channel::Channel;
use crate::core::domain::channels::channel::value_objects::CountingStationId;
use crate::core::domain::channels::repository_port::ChannelRepository;
use crate::core::domain::counting_stations::counting_station::CountingStation;
use crate::core::domain::counting_stations::counting_station::previous_calendar_year;
use crate::core::domain::counting_stations::counting_station::previous_local_day;
use crate::core::domain::counting_stations::counting_station::previous_local_days;
use crate::core::domain::counting_stations::counting_station::value_objects::Id;
use crate::core::domain::counting_stations::repository_port::CountingStationRepository;
use crate::core::domain::data_source::repository_port::DataSourceRepository;
use crate::core::domain::error::DomainError;
use crate::core::domain::jobs::repository_port::JobRepository;
use crate::core::domain::measurements::measurement::value_objects::ChannelId;
use crate::core::domain::measurements::repository_port::{MeasurementRepository, MonthTotal};
use crate::core::domain::station_analytics::service_port::StationAnalyticsServicePort;
use crate::core::domain::station_analytics::{
    GeoBounds, GlobalSummary, GraphResolution, GraphTimeframe, PeriodGraphs, SidebarStationStats,
    StationDetailPage, StationOverviewShell, StationOverviewStats, StationSummary,
    StationsSummaryOverview, StationsSummaryPage, SummaryPeriodGraphs, SummaryStation,
};

use super::resolution::introduced_after;
use super::{graphs, metrics};

pub struct StationAnalyticsService {
    counting_station_repository: Arc<dyn CountingStationRepository + Send + Sync>,
    channel_repository: Arc<dyn ChannelRepository + Send + Sync>,
    measurement_repository: Arc<dyn MeasurementRepository + Send + Sync>,
    job_repository: Arc<dyn JobRepository + Send + Sync>,
    data_source_repository: Arc<dyn DataSourceRepository + Send + Sync>,
}

/// Per-station channel counts and the channel→station id map, restricted to the
/// stations a request actually uses (the two maps `channel_maps` builds
/// together).
type ChannelMaps = (
    HashMap<uuid::Uuid, usize>,
    HashMap<uuid::Uuid, Vec<ChannelId>>,
);

/// The per-station lookup every detail analytics path needs: the station's
/// timezone (typed and as the IANA string it is stored with), its channels and
/// the channel ids the measurement queries take. Resolved once per request by
/// `StationAnalyticsService::detail_scope` instead of re-derived per path.
struct DetailScope {
    tz: Tz,
    timezone: String,
    channels: Vec<Channel>,
    channel_ids: Vec<ChannelId>,
}

impl StationAnalyticsService {
    /// Resolves the station, its timezone and its channels for one detail
    /// request — the preamble the per-station graphs paths share.
    fn detail_scope(&self, station_id: Id) -> Result<DetailScope, DomainError> {
        let station = self.counting_station_repository.find_by_id(station_id)?;
        let tz: Tz = station.timezone.parse()?;
        let timezone = station.timezone.0.clone();
        let channels = self
            .channel_repository
            .find_by_counting_station_id(CountingStationId(station.id.0))?;
        let channel_ids: Vec<ChannelId> = channels
            .iter()
            .map(|channel| ChannelId(channel.id.0))
            .collect();
        Ok(DetailScope {
            tz,
            timezone,
            channels,
            channel_ids,
        })
    }

    pub fn new(
        counting_station_repository: Arc<dyn CountingStationRepository + Send + Sync>,
        channel_repository: Arc<dyn ChannelRepository + Send + Sync>,
        measurement_repository: Arc<dyn MeasurementRepository + Send + Sync>,
        job_repository: Arc<dyn JobRepository + Send + Sync>,
        data_source_repository: Arc<dyn DataSourceRepository + Send + Sync>,
    ) -> Self {
        Self {
            counting_station_repository,
            channel_repository,
            measurement_repository,
            job_repository,
            data_source_repository,
        }
    }

    /// The channels of the given stations, in one set-based query (no whole-table
    /// load, no per-station query).
    fn channels_of_stations(
        &self,
        stations: &[CountingStation],
    ) -> Result<Vec<Channel>, DomainError> {
        let station_ids: Vec<CountingStationId> = stations
            .iter()
            .map(|station| CountingStationId(station.id.0))
            .collect();
        self.channel_repository.find_by_station_ids(&station_ids)
    }

    /// The channels of the given stations grouped by their counting station.
    fn channels_by_station(
        &self,
        stations: &[CountingStation],
    ) -> Result<HashMap<uuid::Uuid, Vec<Channel>>, DomainError> {
        let channels = self.channels_of_stations(stations)?;
        let mut map: HashMap<uuid::Uuid, Vec<Channel>> = HashMap::new();
        for channel in channels {
            map.entry(channel.counting_station_id.0)
                .or_default()
                .push(channel);
        }
        Ok(map)
    }

    /// The coarsest native bucket width (seconds) across the given channels, read
    /// from the pre-aggregated `measurement_channel_bounds` table (one indexed
    /// row per channel — never a scan of `measurements`). `None` when no channel
    /// reports a width yet, so the caller keeps its pre-clamping behaviour.
    fn native_resolution_seconds(
        &self,
        channel_ids: &[ChannelId],
    ) -> Result<Option<i64>, DomainError> {
        Ok(self
            .measurement_repository
            .channel_bounds(channel_ids)?
            .into_iter()
            .filter_map(|bounds| bounds.resolution_seconds)
            .max())
    }

    /// Applies the requested resolution to a fixed-timeframe pair, rejects an
    /// explicit token the period/source cannot serve (the picker disables it)
    /// and clamps the absent-token default to the native width.
    fn prepare_period_pair(
        &self,
        channel_ids: &[ChannelId],
        timeframe: GraphTimeframe,
        resolution: Option<GraphResolution>,
        pair: &mut graphs::WindowPair,
    ) -> Result<(), DomainError> {
        graphs::apply_resolution(&mut pair.current, resolution);
        graphs::apply_resolution(&mut pair.previous, resolution);
        let native = self.native_resolution_seconds(channel_ids)?;
        graphs::validate_resolution(timeframe, resolution, native)?;
        graphs::clamp_to_native(&mut pair.current, native);
        graphs::clamp_to_native(&mut pair.previous, native);
        Ok(())
    }

    /// The custom-range variant: applies the token to the single window,
    /// rejects a token finer than the source and clamps the derived default.
    fn prepare_custom_window(
        &self,
        channel_ids: &[ChannelId],
        resolution: Option<GraphResolution>,
        window: &mut graphs::Window,
    ) -> Result<(), DomainError> {
        graphs::apply_resolution(window, resolution);
        let native = self.native_resolution_seconds(channel_ids)?;
        graphs::validate_custom_resolution(resolution, native)?;
        graphs::clamp_to_native(window, native);
        Ok(())
    }

    /// The positioned stations inside `bounds`, excluding the given ids (the
    /// disabled stations the frontend grays out and keeps out of the
    /// aggregation). The bounds filter is pushed down into the repository, so a
    /// viewport read never loads the whole station table.
    fn included_stations(
        &self,
        bounds: GeoBounds,
        exclude: &[Id],
    ) -> Result<Vec<CountingStation>, DomainError> {
        let in_bounds = self.counting_station_repository.find_in_bounds(
            bounds.min_latitude,
            bounds.min_longitude,
            bounds.max_latitude,
            bounds.max_longitude,
        )?;
        Ok(in_bounds
            .into_iter()
            .filter(|station| !exclude.contains(&station.id))
            .collect())
    }

    /// The summary shell's rendering list: every positioned station the caller
    /// already loaded (disabled ones stay — the frontend grays them out) with its
    /// channel count.
    fn summary_stations(
        stations: &[CountingStation],
        channels_by_station: &HashMap<uuid::Uuid, Vec<Channel>>,
    ) -> Vec<SummaryStation> {
        stations
            .iter()
            .map(|station| {
                let coordinates = station
                    .coordinates
                    .expect("filtered to positioned stations");
                SummaryStation {
                    id: station.id.0,
                    name: station.name.0.clone(),
                    latitude: coordinates.latitude,
                    longitude: coordinates.longitude,
                    channel_count: channels_by_station
                        .get(&station.id.0)
                        .map_or(0, |channels| channels.len()),
                }
            })
            .collect()
    }

    /// The ids of every channel in a station→channels map.
    fn channel_ids_of(channels_by_station: &HashMap<uuid::Uuid, Vec<Channel>>) -> Vec<ChannelId> {
        channels_by_station
            .values()
            .flatten()
            .map(|channel| ChannelId(channel.id.0))
            .collect()
    }

    /// All channels of the given stations flattened to ids, plus the
    /// channel→station map and the stable station-id order (for the per-station
    /// nerd stats).
    fn summary_group_ids(
        stations: &[CountingStation],
        channels_by_station: &HashMap<uuid::Uuid, Vec<Channel>>,
    ) -> (
        Vec<uuid::Uuid>,
        Vec<ChannelId>,
        HashMap<uuid::Uuid, uuid::Uuid>,
    ) {
        let station_ids: Vec<uuid::Uuid> = stations.iter().map(|s| s.id.0).collect();
        let mut channel_ids: Vec<ChannelId> = Vec::new();
        let mut station_of_channel: HashMap<uuid::Uuid, uuid::Uuid> = HashMap::new();
        for station in stations {
            if let Some(channels) = channels_by_station.get(&station.id.0) {
                for channel in channels {
                    channel_ids.push(ChannelId(channel.id.0));
                    station_of_channel.insert(channel.id.0, station.id.0);
                }
            }
        }
        (station_ids, channel_ids, station_of_channel)
    }

    /// The per-month totals over all channels of the given stations, in the
    /// first station's timezone (empty when there are no stations).
    fn summary_monthly_totals(
        &self,
        included: &[CountingStation],
        channels_by_station: &HashMap<uuid::Uuid, Vec<Channel>>,
    ) -> Result<Vec<MonthTotal>, DomainError> {
        let Some(first) = included.first() else {
            return Ok(Vec::new());
        };
        let timezone = first.timezone.0.clone();
        let mut channel_ids: Vec<ChannelId> = Vec::new();
        for station in included {
            if let Some(channels) = channels_by_station.get(&station.id.0) {
                for channel in channels {
                    channel_ids.push(ChannelId(channel.id.0));
                }
            }
        }
        self.measurement_repository
            .sum_by_month(&timezone, &channel_ids, None)
    }

    /// The stations among `included` that already existed before the previous
    /// calendar year (their earliest-ever measurement is before the previous
    /// year's start). Used by the summary monthly chart under the Bike-Trends
    /// setting, so a newly-built station cannot skew the recent months of the
    /// monthly bar chart. The running current year never gates; data loss or
    /// outages inside the year never exclude a station. Reuses the generic
    /// introduced-after predicate, so it stays correct for any future custom
    /// from/to window.
    fn established_stations_for_year(
        &self,
        included: &[CountingStation],
        channels_by_station: &HashMap<uuid::Uuid, Vec<Channel>>,
        now: DateTime<Utc>,
    ) -> Result<Vec<CountingStation>, DomainError> {
        let Some(first) = included.first() else {
            return Ok(Vec::new());
        };
        let tz: Tz = first.timezone.parse()?;
        let (last_year_from, _) = previous_calendar_year(tz, now)?;

        let mut channel_ids: Vec<ChannelId> = Vec::new();
        let mut station_of_channel: HashMap<uuid::Uuid, uuid::Uuid> = HashMap::new();
        for station in included {
            if let Some(channels) = channels_by_station.get(&station.id.0) {
                for channel in channels {
                    channel_ids.push(ChannelId(channel.id.0));
                    station_of_channel.insert(channel.id.0, station.id.0);
                }
            }
        }

        // Per-channel earliest-ever measurement, mapped to stations (the MIN over
        // each station's channels), then keep a station only when it was not
        // introduced at or after the previous year's start.
        let mut earliest_by_station: HashMap<uuid::Uuid, DateTime<Utc>> = HashMap::new();
        for row in self.measurement_repository.channel_bounds(&channel_ids)? {
            if let Some(&station_id) = station_of_channel.get(&row.channel_id) {
                let entry = earliest_by_station.entry(station_id).or_insert(row.first);
                *entry = (*entry).min(row.first);
            }
        }

        Ok(included
            .iter()
            .filter(|station| {
                earliest_by_station
                    .get(&station.id.0)
                    .is_some_and(|&earliest| !introduced_after(earliest, last_year_from))
            })
            .cloned()
            .collect())
    }

    /// The stations whose coordinates lie inside `bounds` (all when `None`),
    /// sorted by name. Shared by `summaries`, `sidebar_shell` and
    /// `sidebar_stats`. When bounds are given the viewport filter is pushed down
    /// into the repository, so a map move never loads the whole station table.
    fn stations_for_bounds(
        &self,
        bounds: Option<GeoBounds>,
    ) -> Result<Vec<CountingStation>, DomainError> {
        let mut stations: Vec<CountingStation> = match bounds {
            Some(bounds) => self.counting_station_repository.find_in_bounds(
                bounds.min_latitude,
                bounds.min_longitude,
                bounds.max_latitude,
                bounds.max_longitude,
            )?,
            None => self.counting_station_repository.find_filtered(None)?,
        };
        stations.sort_by(|a, b| a.name.0.cmp(&b.name.0));
        Ok(stations)
    }

    /// Per-station channel counts and the channel→station id map, restricted to
    /// the given stations.
    fn channel_maps(&self, stations: &[CountingStation]) -> Result<ChannelMaps, DomainError> {
        let channels = self.channels_of_stations(stations)?;
        let mut channel_count_by_station: HashMap<uuid::Uuid, usize> = HashMap::new();
        let mut channels_by_station: HashMap<uuid::Uuid, Vec<ChannelId>> = HashMap::new();
        for channel in &channels {
            let station_id = channel.counting_station_id.0;
            *channel_count_by_station.entry(station_id).or_insert(0) += 1;
            channels_by_station
                .entry(station_id)
                .or_default()
                .push(ChannelId(channel.id.0));
        }
        Ok((channel_count_by_station, channels_by_station))
    }

    /// Sum of each station's channels over its own previous local-day window.
    /// Stations are grouped by timezone so the window math and the per-channel
    /// `SUM` query run once per distinct timezone instead of once per station
    /// (a single query when every station shares a timezone), killing the N+1
    /// of the per-station loop.
    fn bikes_by_station(
        &self,
        stations: &[CountingStation],
        channels_by_station: &HashMap<uuid::Uuid, Vec<ChannelId>>,
        now: DateTime<Utc>,
    ) -> Result<HashMap<uuid::Uuid, i64>, DomainError> {
        let mut stations_by_timezone: HashMap<&str, Vec<&CountingStation>> = HashMap::new();
        for station in stations {
            stations_by_timezone
                .entry(station.timezone.0.as_str())
                .or_default()
                .push(station);
        }

        let mut bikes_by_station: HashMap<uuid::Uuid, i64> = HashMap::new();
        for (_timezone, timezone_stations) in stations_by_timezone {
            // Parse the IANA name through the value object so an unknown name
            // maps to `DomainError` directly.
            let tz = timezone_stations[0].timezone.parse()?;
            let (from, to) = previous_local_day(tz, now)?;

            // One query: the previous-local-day total of every channel of every
            // station sharing this timezone.
            let mut all_channel_ids: Vec<ChannelId> = Vec::new();
            for station in &timezone_stations {
                if let Some(channel_ids) = channels_by_station.get(&station.id.0) {
                    all_channel_ids.extend_from_slice(channel_ids);
                }
            }
            // The previous-local-day window is a complete local day, so the
            // per-channel totals come from the daily rollup instead of scanning
            // the raw history.
            let totals = self.measurement_repository.sum_daily_by_channel(
                from,
                to,
                timezone_stations[0].timezone.0.as_str(),
                &all_channel_ids,
                None,
            )?;
            let total_by_channel: HashMap<uuid::Uuid, i64> = totals
                .into_iter()
                .map(|total| (total.channel_id, total.total))
                .collect();

            for station in timezone_stations {
                let bikes = match channels_by_station.get(&station.id.0) {
                    Some(channel_ids) => channel_ids
                        .iter()
                        .map(|id| total_by_channel.get(&id.0).copied().unwrap_or(0))
                        .sum(),
                    None => 0,
                };
                bikes_by_station.insert(station.id.0, bikes);
            }
        }
        Ok(bikes_by_station)
    }
}

impl StationAnalyticsServicePort for StationAnalyticsService {
    fn summaries(
        &self,
        bounds: Option<GeoBounds>,
        now: DateTime<Utc>,
    ) -> Result<Vec<StationSummary>, DomainError> {
        let stations = self.stations_for_bounds(bounds)?;
        let (channel_count_by_station, channels_by_station) = self.channel_maps(&stations)?;
        let bikes_by_station = self.bikes_by_station(&stations, &channels_by_station, now)?;
        Ok(stations
            .into_iter()
            .map(|station| {
                let station_id = station.id.0;
                StationSummary {
                    station,
                    channel_count: channel_count_by_station
                        .get(&station_id)
                        .copied()
                        .unwrap_or(0),
                    bikes_last_day: bikes_by_station.get(&station_id).copied().unwrap_or(0),
                }
            })
            .collect())
    }

    fn sidebar_shell(&self, bounds: GeoBounds) -> Result<Vec<CountingStation>, DomainError> {
        self.stations_for_bounds(Some(bounds))
    }

    fn sidebar_stats(
        &self,
        bounds: GeoBounds,
        now: DateTime<Utc>,
    ) -> Result<Vec<SidebarStationStats>, DomainError> {
        let stations = self.stations_for_bounds(Some(bounds))?;
        let (channel_count_by_station, channels_by_station) = self.channel_maps(&stations)?;
        let bikes_by_station = self.bikes_by_station(&stations, &channels_by_station, now)?;
        Ok(stations
            .into_iter()
            .map(|station| SidebarStationStats {
                station_id: station.id.0,
                channel_count: channel_count_by_station
                    .get(&station.id.0)
                    .copied()
                    .unwrap_or(0),
                bikes_last_day: bikes_by_station.get(&station.id.0).copied().unwrap_or(0),
            })
            .collect())
    }

    fn global_summary(
        &self,
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<GlobalSummary, DomainError> {
        let stations = self.counting_station_repository.find_all()?;
        let channels = self.channel_repository.find_all()?;

        let mut channels_by_station: HashMap<uuid::Uuid, Vec<ChannelId>> = HashMap::new();
        let mut station_of_channel: HashMap<uuid::Uuid, uuid::Uuid> = HashMap::new();
        for channel in &channels {
            let station_id = channel.counting_station_id.0;
            channels_by_station
                .entry(station_id)
                .or_default()
                .push(ChannelId(channel.id.0));
            station_of_channel.insert(channel.id.0, station_id);
        }

        // The per-station previous-local-day totals, computed with one SUM query
        // per distinct timezone (see `bikes_by_station`) instead of one query
        // per station.
        let bikes_by_station = self.bikes_by_station(&stations, &channels_by_station, now)?;

        // Bike-Trends: only count stations that already existed before the
        // previous local day (the comparison day), so a newly-built station
        // cannot skew the header total. Data loss or outages do not exclude a
        // station. The per-channel earliest-ever timestamps are fetched in a
        // single query across every channel (no per-station N+1).
        let mut earliest_by_station: HashMap<uuid::Uuid, DateTime<Utc>> = HashMap::new();
        if exclude_new_stations {
            let all_channel_ids: Vec<ChannelId> = channels
                .iter()
                .map(|channel| ChannelId(channel.id.0))
                .collect();
            for bound in self
                .measurement_repository
                .channel_bounds(&all_channel_ids)?
            {
                if let Some(&station_id) = station_of_channel.get(&bound.channel_id) {
                    let entry = earliest_by_station.entry(station_id).or_insert(bound.first);
                    *entry = (*entry).min(bound.first);
                }
            }
        }

        let mut bikes_last_day_total = 0i64;
        for station in &stations {
            if exclude_new_stations {
                let tz: Tz = station.timezone.parse()?;
                let (before_from, _) = previous_local_days(tz, now, 2)?;
                // No earliest (a station without measurements) is treated as
                // "new": it has no baseline, and contributes 0 either way.
                let introduced = earliest_by_station
                    .get(&station.id.0)
                    .is_none_or(|&earliest| introduced_after(earliest, before_from));
                if introduced {
                    continue;
                }
            }
            bikes_last_day_total += bikes_by_station.get(&station.id.0).copied().unwrap_or(0);
        }

        Ok(GlobalSummary {
            station_count: stations.len(),
            channel_count: channels.len(),
            bikes_last_day_total,
            last_update: metrics::last_update(
                self.job_repository.as_ref(),
                self.data_source_repository.as_ref(),
            )?,
        })
    }

    fn overview_shell(&self, station_id: Id) -> Result<StationOverviewShell, DomainError> {
        let station = self.counting_station_repository.find_by_id(station_id)?;
        let channels = self
            .channel_repository
            .find_by_counting_station_id(CountingStationId(station.id.0))?;
        let channel_count = channels.len();
        Ok(StationOverviewShell {
            station,
            channel_count,
            last_update: metrics::last_update(
                self.job_repository.as_ref(),
                self.data_source_repository.as_ref(),
            )?,
        })
    }

    fn detail_page(
        &self,
        station_id: Id,
        _now: DateTime<Utc>,
    ) -> Result<StationDetailPage, DomainError> {
        let station = self.counting_station_repository.find_by_id(station_id)?;
        let channels = self
            .channel_repository
            .find_by_counting_station_id(CountingStationId(station.id.0))?;
        let channel_ids: Vec<ChannelId> = channels
            .iter()
            .map(|channel| ChannelId(channel.id.0))
            .collect();
        Ok(StationDetailPage {
            station,
            channels,
            last_update: metrics::last_update(
                self.job_repository.as_ref(),
                self.data_source_repository.as_ref(),
            )?,
            resolution_seconds: self.native_resolution_seconds(&channel_ids)?,
        })
    }

    fn detail_overview_stats(
        &self,
        station_id: Id,
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<StationOverviewStats, DomainError> {
        let station = self.counting_station_repository.find_by_id(station_id)?;

        let channels = self
            .channel_repository
            .find_by_counting_station_id(CountingStationId(station.id.0))?;
        let channel_ids: Vec<ChannelId> = channels
            .iter()
            .map(|channel| ChannelId(channel.id.0))
            .collect();

        let mut channels_by_station = HashMap::new();
        channels_by_station.insert(station.id.0, channels);
        let metrics = metrics::metric_windows(
            self.measurement_repository.as_ref(),
            std::slice::from_ref(&station),
            &channels_by_station,
            now,
            exclude_new_stations,
        )?;

        // All-time total: the sum of the per-month totals across the station's
        // channels (reuses the existing monthly aggregate).
        let total_bikes: i64 = self
            .measurement_repository
            .sum_by_month(&station.timezone.0, &channel_ids, None)?
            .iter()
            .map(|month| month.total)
            .sum();

        Ok(StationOverviewStats {
            total_bikes,
            metrics,
        })
    }

    fn detail_graphs_timeframe(
        &self,
        station_id: Id,
        timeframe: GraphTimeframe,
        resolution: Option<GraphResolution>,
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<PeriodGraphs, DomainError> {
        let DetailScope {
            tz,
            timezone,
            channels,
            channel_ids,
        } = self.detail_scope(station_id)?;
        let windows = graphs::graph_windows(tz, now)?;
        let mut pair = match timeframe {
            GraphTimeframe::Day => windows.day,
            GraphTimeframe::Week => windows.week,
            GraphTimeframe::Last30Days => windows.last_30_days,
            GraphTimeframe::Year => windows.year,
        };
        self.prepare_period_pair(&channel_ids, timeframe, resolution, &mut pair)?;
        graphs::period_graphs_per_channel(
            self.measurement_repository.as_ref(),
            &pair.current,
            Some(&pair.previous),
            &timezone,
            tz,
            now,
            &channel_ids,
            &channels,
            exclude_new_stations,
        )
    }

    fn detail_graphs_custom(
        &self,
        station_id: Id,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        resolution: Option<GraphResolution>,
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<PeriodGraphs, DomainError> {
        let DetailScope {
            tz,
            timezone,
            channels,
            channel_ids,
        } = self.detail_scope(station_id)?;
        let mut current = graphs::custom_window(tz, from, to)?;
        self.prepare_custom_window(&channel_ids, resolution, &mut current)?;
        graphs::period_graphs_per_channel(
            self.measurement_repository.as_ref(),
            &current,
            None,
            &timezone,
            tz,
            now,
            &channel_ids,
            &channels,
            exclude_new_stations,
        )
    }

    fn detail_monthly(
        &self,
        station_id: Id,
        _now: DateTime<Utc>,
    ) -> Result<Vec<MonthTotal>, DomainError> {
        let station = self.counting_station_repository.find_by_id(station_id)?;
        let timezone = station.timezone.0.clone();
        let channels = self
            .channel_repository
            .find_by_counting_station_id(CountingStationId(station.id.0))?;
        let channel_ids: Vec<ChannelId> = channels
            .iter()
            .map(|channel| ChannelId(channel.id.0))
            .collect();
        self.measurement_repository
            .sum_by_month(&timezone, &channel_ids, None)
    }

    fn stations_summary_page(
        &self,
        bounds: GeoBounds,
        _now: DateTime<Utc>,
    ) -> Result<StationsSummaryPage, DomainError> {
        // One station + channel read for the whole shell: the list and the
        // coarsest native width (from the rollup-maintained bounds aggregate)
        // both derive from it.
        let in_bounds = self.counting_station_repository.find_in_bounds(
            bounds.min_latitude,
            bounds.min_longitude,
            bounds.max_latitude,
            bounds.max_longitude,
        )?;
        let channels_by_station = self.channels_by_station(&in_bounds)?;
        Ok(StationsSummaryPage {
            stations: Self::summary_stations(&in_bounds, &channels_by_station),
            resolution_seconds: self
                .native_resolution_seconds(&Self::channel_ids_of(&channels_by_station))?,
            last_update: metrics::last_update(
                self.job_repository.as_ref(),
                self.data_source_repository.as_ref(),
            )?,
        })
    }

    fn stations_summary_overview(
        &self,
        bounds: GeoBounds,
        exclude: &[Id],
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<StationsSummaryOverview, DomainError> {
        let included = self.included_stations(bounds, exclude)?;
        let channels_by_station = self.channels_by_station(&included)?;
        let metrics = metrics::metric_windows(
            self.measurement_repository.as_ref(),
            &included,
            &channels_by_station,
            now,
            exclude_new_stations,
        )?;
        let channel_count = included
            .iter()
            .map(|station| {
                channels_by_station
                    .get(&station.id.0)
                    .map_or(0, |channels| channels.len())
            })
            .sum();
        let total_bikes: i64 = self
            .summary_monthly_totals(&included, &channels_by_station)?
            .iter()
            .map(|month| month.total)
            .sum();
        Ok(StationsSummaryOverview {
            channel_count,
            total_bikes,
            metrics,
        })
    }

    fn stations_summary_graphs_timeframe(
        &self,
        bounds: GeoBounds,
        exclude: &[Id],
        timeframe: GraphTimeframe,
        resolution: Option<GraphResolution>,
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<SummaryPeriodGraphs, DomainError> {
        let included = self.included_stations(bounds, exclude)?;
        let Some(first) = included.first() else {
            return Ok(SummaryPeriodGraphs::empty());
        };
        let channels_by_station = self.channels_by_station(&included)?;
        let (station_ids, channel_ids, station_of_channel) =
            Self::summary_group_ids(&included, &channels_by_station);
        let tz: Tz = first.timezone.parse()?;
        let timezone = first.timezone.0.clone();
        let windows = graphs::graph_windows(tz, now)?;
        let mut pair = match timeframe {
            GraphTimeframe::Day => windows.day,
            GraphTimeframe::Week => windows.week,
            GraphTimeframe::Last30Days => windows.last_30_days,
            GraphTimeframe::Year => windows.year,
        };
        self.prepare_period_pair(&channel_ids, timeframe, resolution, &mut pair)?;
        graphs::period_graphs_per_station(
            self.measurement_repository.as_ref(),
            &pair.current,
            Some(&pair.previous),
            &timezone,
            tz,
            now,
            &channel_ids,
            &station_ids,
            &station_of_channel,
            exclude_new_stations,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn stations_summary_graphs_custom(
        &self,
        bounds: GeoBounds,
        exclude: &[Id],
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        resolution: Option<GraphResolution>,
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<SummaryPeriodGraphs, DomainError> {
        let included = self.included_stations(bounds, exclude)?;
        let Some(first) = included.first() else {
            return Ok(SummaryPeriodGraphs::empty());
        };
        let channels_by_station = self.channels_by_station(&included)?;
        let (station_ids, channel_ids, station_of_channel) =
            Self::summary_group_ids(&included, &channels_by_station);
        let tz: Tz = first.timezone.parse()?;
        let timezone = first.timezone.0.clone();
        let mut current = graphs::custom_window(tz, from, to)?;
        self.prepare_custom_window(&channel_ids, resolution, &mut current)?;
        graphs::period_graphs_per_station(
            self.measurement_repository.as_ref(),
            &current,
            None,
            &timezone,
            tz,
            now,
            &channel_ids,
            &station_ids,
            &station_of_channel,
            exclude_new_stations,
        )
    }

    fn stations_summary_monthly(
        &self,
        bounds: GeoBounds,
        exclude: &[Id],
        now: DateTime<Utc>,
        exclude_new_stations: bool,
    ) -> Result<Vec<MonthTotal>, DomainError> {
        let included = self.included_stations(bounds, exclude)?;
        let channels_by_station = self.channels_by_station(&included)?;
        let included = if exclude_new_stations {
            self.established_stations_for_year(&included, &channels_by_station, now)?
        } else {
            included
        };
        self.summary_monthly_totals(&included, &channels_by_station)
    }
}
