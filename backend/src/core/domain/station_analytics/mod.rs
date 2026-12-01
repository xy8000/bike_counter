//! Business domain module for all station analytics aggregations behind the BFF
//! endpoints: the per-station summaries (sidebar/search), the whole-system global
//! summary (header), the station overview page, the station detail page and the
//! aggregated station-summary page.
//!
//! The detail and summary pages are served as a light **page shell** (the
//! metadata/channels/stations the layout needs) plus a set of **per-card
//! aggregates** (overview metrics, one timeframe of graph data, monthly totals).
//! Each card is requested and cached independently and takes an `as_of`
//! reference time, so a windowed card is a pure function of its URL.
//!
//! - Models: [`StationSummary`], [`GlobalSummary`], [`StationOverview`],
//!   [`StationDetailPage`], [`StationsSummaryPage`], [`GraphTimeframe`],
//!   [`GeoBounds`].
//! - Driving port: [`service_port::StationAnalyticsServicePort`] (implemented by
//!   `StationAnalyticsService`).

use chrono::{DateTime, Utc};

use crate::core::domain::channels::channel::Channel;
use crate::core::domain::counting_stations::counting_station::CountingStation;
use crate::core::domain::measurements::repository_port::{
    BucketGranularity, ChannelTotal, HourTotal, TimeBucket, WeekdayTotal,
};

// ---------------------------------------------------------------------------
// Per-station summary (sidebar / search dialog)
// ---------------------------------------------------------------------------

/// A counting station enriched with its channel count and the number of bikes
/// measured across all of its channels on the previous complete local day (in
/// the station's own timezone).
#[derive(Debug, Clone)]
pub struct StationSummary {
    pub station: CountingStation,
    pub channel_count: usize,
    pub bikes_last_day: i64,
}

/// The per-station stats returned by the sidebar's stats sub-resource: the
/// channel count and the bikes measured on the previous complete local day (in
/// the station's own timezone). The sidebar shell carries the identity
/// (image + name + description) and this carries the expensive aggregate.
#[derive(Debug, Clone)]
pub struct SidebarStationStats {
    pub station_id: uuid::Uuid,
    pub channel_count: usize,
    pub bikes_last_day: i64,
}

// ---------------------------------------------------------------------------
// Whole-system (global) summary
// ---------------------------------------------------------------------------

/// Statistics over the whole server (all counting stations, all channels, all
/// measurements), independent of the current map view or any bounding box.
///
/// Deliberately not bound to any single counting station, so non-station
/// statistics (last update now, jobs later) can be added without touching the
/// station-summary model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalSummary {
    pub station_count: usize,
    pub channel_count: usize,
    /// Sum of every station's previous complete local day total (each in its
    /// own timezone).
    pub bikes_last_day_total: i64,
    /// Timestamp of the most recent successful data-source update.
    pub last_update: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Station overview page
// ---------------------------------------------------------------------------

/// The **shell** of the station overview panel: the station itself (the BFF
/// resolves the image URL from `station.image_asset_id`), its channel count and
/// the timestamp of the most recent successful data-source update. No
/// aggregation — the stats card (`total_bikes` + the four metrics) is served by
/// the same `detail_overview_stats` used by the detail page.
#[derive(Debug, Clone)]
pub struct StationOverviewShell {
    pub station: CountingStation,
    pub channel_count: usize,
    pub last_update: Option<DateTime<Utc>>,
}

/// The raw sums for a metric's period (`current`) and the immediately preceding
/// period of equal length (`previous`). The BFF derives the up/down/flat trend
/// and the percentage delta from these two numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricWindow {
    pub key: MetricKey,
    pub current: i64,
    pub previous: i64,
    /// True (single-station analytics, Bike-Trends setting on) when the station
    /// does **not** have measurements covering the whole current and previous
    /// window of this metric, i.e. it is "new" and has no like-for-like baseline.
    /// The UI then shows a neutral "New" indicator instead of a trend arrow.
    pub is_new: bool,
}

/// The metrics shown on the overview panel (and reused by the detail page and
/// the station-summary page), each over a **complete calendar period** in the
/// station's timezone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricKey {
    /// The previous full local day.
    LastDay,
    /// The previous 7 full local days.
    Last7Days,
    /// The previous full calendar month.
    LastMonth,
    /// The previous full calendar year.
    LastYear,
}

impl MetricKey {
    /// Stable string key used in the BFF payload.
    pub fn as_str(&self) -> &'static str {
        match self {
            MetricKey::LastDay => "last_day",
            MetricKey::Last7Days => "last_7_days",
            MetricKey::LastMonth => "last_month",
            MetricKey::LastYear => "last_year",
        }
    }
}

// ---------------------------------------------------------------------------
// Station detail page
// ---------------------------------------------------------------------------

/// Everything the detail page **shell** needs to render its layout: the station
/// metadata (the BFF resolves the image URL from `station.image_asset_id`), its
/// channels (chart legend / pie labels) and the last successful update. No graph
/// aggregation — each stats card fetches its own data via the HATEOAS links.
#[derive(Debug, Clone)]
pub struct StationDetailPage {
    pub station: CountingStation,
    pub channels: Vec<Channel>,
    pub last_update: Option<DateTime<Utc>>,
    /// The coarsest native bucket width (seconds) across the station's channels,
    /// read from the rollup-maintained bounds aggregate. `None` when the width is
    /// unknown: the UI then offers every resolution and says nothing about the
    /// source's granularity.
    pub resolution_seconds: Option<i64>,
}

/// The overview card of the detail page: the all-time total and the four trend
/// metrics. This is the subset of [`StationOverview`] the detail page renders.
#[derive(Debug, Clone)]
pub struct StationOverviewStats {
    /// All-time total of bikes counted across the station's channels.
    pub total_bikes: i64,
    pub metrics: Vec<MetricWindow>,
}

/// The graph data for one selectable timeframe: the current and previous period
/// time-series (for the overlapped comparison), the weekday radar and channel
/// pie of the current period, and the same graphs per channel (nerd stats).
#[derive(Debug, Clone)]
pub struct PeriodGraphs {
    /// The current period's time-series, **without zero-filling** — a bucket
    /// only exists where measurements exist, so the running current week/year
    /// simply end at the latest data point.
    pub current: Vec<TimeBucket>,
    /// The immediately preceding period of equal length (the previous day, last
    /// week, the 30 days before, the previous calendar year).
    pub previous: Vec<TimeBucket>,
    /// Bikes per ISO weekday (1 = Mon .. 7 = Sun) over the current period.
    pub weekday_radar: Vec<WeekdayTotal>,
    /// Bikes per ISO weekday over the immediately preceding period (compare).
    pub weekday_radar_previous: Vec<WeekdayTotal>,
    /// Bikes per local hour of day (0 = midnight .. 23 = 23:00) over the current
    /// period.
    pub hourly: Vec<HourTotal>,
    /// Bikes per local hour of day over the immediately preceding period
    /// (compare).
    pub hourly_previous: Vec<HourTotal>,
    /// Channel shares over the current period (pie chart).
    pub channel_pie: Vec<ChannelTotal>,
    /// One series per channel for the time-series graphs (nerd stats).
    pub per_channel: Vec<PerChannelSeries>,
    /// The bucket resolution the series were actually aggregated into (the
    /// requested/derived width clamped to the data's native width). `None` when
    /// the effective width has no selectable token (e.g. the 5-minute default of
    /// the day timeframe). The UI labels the chart from this, not from the
    /// requested level.
    pub resolution: Option<GraphResolution>,
    /// True (detail page, Bike-Trends setting on) when the station does **not**
    /// have measurements covering the whole current and previous window of this
    /// timeframe, i.e. it is "new" and the previous-period comparison is not
    /// meaningful. The UI then shows a "no full-period data to compare" notice.
    pub is_new: bool,
}

/// The same graphs restricted to a single channel (nerd stats).
#[derive(Debug, Clone)]
pub struct PerChannelSeries {
    pub channel_id: uuid::Uuid,
    pub current: Vec<TimeBucket>,
    pub previous: Vec<TimeBucket>,
    /// Bikes per ISO weekday (1 = Mon .. 7 = Sun) over the current period.
    pub weekday_radar: Vec<WeekdayTotal>,
    /// Bikes per ISO weekday over the immediately preceding period (compare).
    pub weekday_radar_previous: Vec<WeekdayTotal>,
    /// Bikes per local hour of day over the current period.
    pub hourly: Vec<HourTotal>,
    /// Bikes per local hour of day over the immediately preceding period
    /// (compare).
    pub hourly_previous: Vec<HourTotal>,
}

/// One selectable slot of a period's resolution changer: the persisted rank
/// (`high` / `mid` / `low`) and the concrete resolution token it maps to for
/// that period. The rank is a UI/persistence value; the token is what the API
/// serves, so the same rank means a different width per period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionOption {
    pub level: &'static str,
    pub resolution: GraphResolution,
}

/// The slots of the four fixed periods, finest first. Mirrors the resolution
/// changer: `day` 15m/30m/hour, `week` 30m/hour/day, `last_30_days`
/// hour/day/week, `year` day/week/month.
const DAY_RESOLUTIONS: [ResolutionOption; 3] = [
    ResolutionOption {
        level: "high",
        resolution: GraphResolution::FifteenMinutes,
    },
    ResolutionOption {
        level: "mid",
        resolution: GraphResolution::ThirtyMinutes,
    },
    ResolutionOption {
        level: "low",
        resolution: GraphResolution::Hour,
    },
];

const WEEK_RESOLUTIONS: [ResolutionOption; 3] = [
    ResolutionOption {
        level: "high",
        resolution: GraphResolution::ThirtyMinutes,
    },
    ResolutionOption {
        level: "mid",
        resolution: GraphResolution::Hour,
    },
    ResolutionOption {
        level: "low",
        resolution: GraphResolution::Day,
    },
];

const LAST_30_DAYS_RESOLUTIONS: [ResolutionOption; 3] = [
    ResolutionOption {
        level: "high",
        resolution: GraphResolution::Hour,
    },
    ResolutionOption {
        level: "mid",
        resolution: GraphResolution::Day,
    },
    ResolutionOption {
        level: "low",
        resolution: GraphResolution::Week,
    },
];

const YEAR_RESOLUTIONS: [ResolutionOption; 3] = [
    ResolutionOption {
        level: "high",
        resolution: GraphResolution::Day,
    },
    ResolutionOption {
        level: "mid",
        resolution: GraphResolution::Week,
    },
    ResolutionOption {
        level: "low",
        resolution: GraphResolution::Month,
    },
];

/// One selectable timeframe of the detail/summary graphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GraphTimeframe {
    /// 24 hours: the last complete local day (5-minute buckets) vs the day
    /// before.
    Day,
    /// Current + last week (1-hour buckets, Monday-aligned).
    Week,
    /// Last 30 days (1-day buckets) vs the 30 days before.
    Last30Days,
    /// Current year (1-day buckets) vs the previous calendar year.
    Year,
}

impl GraphTimeframe {
    pub const ALL: [GraphTimeframe; 4] = [
        GraphTimeframe::Day,
        GraphTimeframe::Week,
        GraphTimeframe::Last30Days,
        GraphTimeframe::Year,
    ];

    /// Stable string key used in the BFF payload and the sub-resource path.
    pub fn as_str(&self) -> &'static str {
        match self {
            GraphTimeframe::Day => "day",
            GraphTimeframe::Week => "week",
            GraphTimeframe::Last30Days => "last_30_days",
            GraphTimeframe::Year => "year",
        }
    }

    /// Parses the string key used by the BFF sub-resource path; `None` for an
    /// unknown key.
    pub fn from_key(key: &str) -> Option<GraphTimeframe> {
        GraphTimeframe::ALL
            .into_iter()
            .find(|tf| tf.as_str() == key)
    }

    /// The three resolution slots this period offers, finest first. This is the
    /// single source of the period -> resolution table: the BFF capability
    /// payload and the request validator both read it, so a hand-edited URL and
    /// the dialog cannot disagree about what a period supports.
    pub fn resolution_options(&self) -> &'static [ResolutionOption] {
        match self {
            GraphTimeframe::Day => &DAY_RESOLUTIONS,
            GraphTimeframe::Week => &WEEK_RESOLUTIONS,
            GraphTimeframe::Last30Days => &LAST_30_DAYS_RESOLUTIONS,
            GraphTimeframe::Year => &YEAR_RESOLUTIONS,
        }
    }

    /// Whether this period offers `resolution` as one of its three slots.
    pub fn offers(&self, resolution: GraphResolution) -> bool {
        self.resolution_options()
            .iter()
            .any(|option| option.resolution == resolution)
    }

    /// Whether this period offers `resolution` **and** the source's native width
    /// can serve it. An unknown native width makes every offered slot available.
    pub fn resolves(&self, resolution: GraphResolution, native_seconds: Option<i64>) -> bool {
        self.offers(resolution) && !resolution.is_finer_than(native_seconds)
    }

    /// The offered tokens whose width the source can serve, in slot order.
    pub fn supported_tokens(&self, native_seconds: Option<i64>) -> Vec<&'static str> {
        self.resolution_options()
            .iter()
            .filter(|option| !option.resolution.is_finer_than(native_seconds))
            .map(|option| option.resolution.as_str())
            .collect()
    }
}

/// The bucket resolution of the detail/summary graphs, selected by the
/// Bike-Trends resolution changer (one of `high` / `mid` / `low` per timeframe,
/// sent by the frontend as its concrete granularity token).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GraphResolution {
    FifteenMinutes,
    ThirtyMinutes,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
}

impl GraphResolution {
    pub const ALL: [GraphResolution; 7] = [
        GraphResolution::FifteenMinutes,
        GraphResolution::ThirtyMinutes,
        GraphResolution::Hour,
        GraphResolution::Day,
        GraphResolution::Week,
        GraphResolution::Month,
        GraphResolution::Quarter,
    ];

    /// Stable string key used in the BFF `resolution` query parameter.
    pub fn as_str(&self) -> &'static str {
        match self {
            GraphResolution::FifteenMinutes => "15m",
            GraphResolution::ThirtyMinutes => "30m",
            GraphResolution::Hour => "hour",
            GraphResolution::Day => "day",
            GraphResolution::Week => "week",
            GraphResolution::Month => "month",
            GraphResolution::Quarter => "quarter",
        }
    }

    /// Parses the string key used by the BFF `resolution` query parameter;
    /// `None` for an unknown key.
    pub fn from_key(key: &str) -> Option<GraphResolution> {
        GraphResolution::ALL.into_iter().find(|r| r.as_str() == key)
    }

    /// The repository bucket granularity this resolution aggregates into.
    /// Fixed-width resolutions (15/30 minutes, 1 hour) use `date_bin` buckets;
    /// day/week/month/quarter use calendar-aligned buckets.
    pub fn to_bucket_granularity(self) -> BucketGranularity {
        match self {
            GraphResolution::FifteenMinutes => BucketGranularity::Fixed { seconds: 15 * 60 },
            GraphResolution::ThirtyMinutes => BucketGranularity::Fixed { seconds: 30 * 60 },
            GraphResolution::Hour => BucketGranularity::Fixed { seconds: 60 * 60 },
            GraphResolution::Day => BucketGranularity::Day,
            GraphResolution::Week => BucketGranularity::Week,
            GraphResolution::Month => BucketGranularity::Month,
            GraphResolution::Quarter => BucketGranularity::Quarter,
        }
    }

    /// The width this resolution represents, in seconds. Calendar tiers use
    /// their shortest possible length; that is enough to order them and to
    /// compare them with a native width.
    pub fn width_seconds(self) -> i64 {
        const SECONDS_PER_DAY: i64 = 24 * 60 * 60;
        match self {
            GraphResolution::FifteenMinutes => 15 * 60,
            GraphResolution::ThirtyMinutes => 30 * 60,
            GraphResolution::Hour => 60 * 60,
            GraphResolution::Day => SECONDS_PER_DAY,
            GraphResolution::Week => 7 * SECONDS_PER_DAY,
            GraphResolution::Month => 28 * SECONDS_PER_DAY,
            GraphResolution::Quarter => 90 * SECONDS_PER_DAY,
        }
    }

    /// Whether this bucket is finer than a source that natively delivers
    /// `native_seconds`-wide values. An unknown (or non-positive) native width
    /// is never finer.
    pub fn is_finer_than(self, native_seconds: Option<i64>) -> bool {
        matches!(native_seconds, Some(seconds) if seconds > 0 && self.width_seconds() < seconds)
    }

    /// The selectable token equivalent of an effective bucket granularity.
    /// Fixed widths without a token — the 5-minute default of the day timeframe,
    /// or a native width between two token widths — map to `None`, so the API
    /// reports "unknown" instead of inventing precision.
    pub fn from_bucket_granularity(granularity: BucketGranularity) -> Option<GraphResolution> {
        match granularity {
            BucketGranularity::Fixed { seconds } if seconds == 15 * 60 => {
                Some(GraphResolution::FifteenMinutes)
            }
            BucketGranularity::Fixed { seconds } if seconds == 30 * 60 => {
                Some(GraphResolution::ThirtyMinutes)
            }
            BucketGranularity::Fixed { seconds } if seconds == 60 * 60 => {
                Some(GraphResolution::Hour)
            }
            BucketGranularity::Fixed { seconds } if seconds == 24 * 60 * 60 => {
                Some(GraphResolution::Day)
            }
            BucketGranularity::Fixed { .. } => None,
            BucketGranularity::Day => Some(GraphResolution::Day),
            BucketGranularity::Week => Some(GraphResolution::Week),
            BucketGranularity::Month => Some(GraphResolution::Month),
            BucketGranularity::Quarter => Some(GraphResolution::Quarter),
        }
    }

    /// The narrowest selectable resolution that is at least `seconds` wide.
    ///
    /// This is the width a source with a native width of `seconds` is served at
    /// when a finer level is requested: a 1-day source cannot produce hourly
    /// halves of a day, so it is aggregated into day buckets. Widths finer than
    /// every token (5- and 10-minute sources) map to `FifteenMinutes`; they are
    /// never clamped *from* a coarser selection because the clamp only widens.
    pub fn at_least(seconds: i64) -> GraphResolution {
        const SECONDS_PER_15_MINUTES: i64 = 15 * 60;
        const SECONDS_PER_30_MINUTES: i64 = 30 * 60;
        const SECONDS_PER_HOUR: i64 = 60 * 60;
        const SECONDS_PER_DAY: i64 = 24 * 60 * 60;
        const SECONDS_PER_WEEK: i64 = 7 * SECONDS_PER_DAY;
        const SECONDS_PER_MONTH: i64 = 31 * SECONDS_PER_DAY;
        if seconds <= SECONDS_PER_15_MINUTES {
            GraphResolution::FifteenMinutes
        } else if seconds <= SECONDS_PER_30_MINUTES {
            GraphResolution::ThirtyMinutes
        } else if seconds <= SECONDS_PER_HOUR {
            GraphResolution::Hour
        } else if seconds <= SECONDS_PER_DAY {
            GraphResolution::Day
        } else if seconds <= SECONDS_PER_WEEK {
            GraphResolution::Week
        } else if seconds <= SECONDS_PER_MONTH {
            GraphResolution::Month
        } else {
            GraphResolution::Quarter
        }
    }
}

// ---------------------------------------------------------------------------
// Station-summary page (aggregated over the visible stations)
// ---------------------------------------------------------------------------

/// Everything the station-summary page **shell** needs to render its layout: the
/// station list (for the map and the toggle), the coarsest native bucket width
/// of those stations and the last successful update. The aggregated channel
/// count / metrics / graphs are exclude-dependent, so they live in the per-card
/// sub-resources instead.
#[derive(Debug, Clone)]
pub struct StationsSummaryPage {
    /// Every positioned station inside the requested bounds (including any the
    /// caller has disabled — the frontend grays those out and they are excluded
    /// from the aggregation).
    pub stations: Vec<SummaryStation>,
    /// Coarsest native bucket width (seconds) across the shell's stations
    /// (including the disabled ones: the shell is bounds-scoped, so it never
    /// claims a finer width than any station it lists), or `None` when no
    /// channel reports a width yet.
    pub resolution_seconds: Option<i64>,
    /// Timestamp of the most recent successful data-source update.
    pub last_update: Option<DateTime<Utc>>,
}

/// The overview card of the summary page: the aggregated channel count, the
/// all-time total and the four trend metrics over the **included** stations.
#[derive(Debug, Clone)]
pub struct StationsSummaryOverview {
    /// Total number of channels across the included stations.
    pub channel_count: usize,
    /// The all-time total of bikes counted across the included stations'
    /// channels (the whole history, not a window).
    pub total_bikes: i64,
    /// The four overview metrics (day / 7 days / month / year) aggregated over
    /// the included stations, each in its own timezone.
    pub metrics: Vec<MetricWindow>,
}

/// A minimal station reference for the summary page's map + legend. Coordinates
/// are non-optional because the summary page only renders positioned stations
/// (inside the requested bounds).
#[derive(Debug, Clone)]
pub struct SummaryStation {
    pub id: uuid::Uuid,
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
    pub channel_count: usize,
}

/// The graph data for one timeframe of the summary page: the aggregate current
/// and previous period time-series, the aggregate weekday radar, the
/// per-station pie and one series per **station** (nerd stats).
#[derive(Debug, Clone)]
pub struct SummaryPeriodGraphs {
    /// The current period's time-series, **without zero-filling**.
    pub current: Vec<TimeBucket>,
    /// The immediately preceding period of equal length.
    pub previous: Vec<TimeBucket>,
    /// Bikes per ISO weekday (1 = Mon .. 7 = Sun) over the current period.
    pub weekday_radar: Vec<WeekdayTotal>,
    /// Bikes per ISO weekday over the immediately preceding period (compare).
    pub weekday_radar_previous: Vec<WeekdayTotal>,
    /// Bikes per local hour of day (0 = midnight .. 23 = 23:00) over the current
    /// period.
    pub hourly: Vec<HourTotal>,
    /// Bikes per local hour of day over the immediately preceding period
    /// (compare).
    pub hourly_previous: Vec<HourTotal>,
    /// Per-station shares over the current period (pie chart).
    pub station_pie: Vec<StationTotal>,
    /// One series per station for the time-series graphs (nerd stats).
    pub per_station: Vec<PerStationSeries>,
    /// The bucket resolution the aggregate series were actually aggregated into
    /// (the requested/derived width clamped to the coarsest native width across
    /// the included stations). The summary label derives from this.
    pub resolution: Option<GraphResolution>,
}

impl SummaryPeriodGraphs {
    /// The payload for a selection without any station: every series empty and
    /// no effective resolution. Exists so the two "no station in bounds" paths
    /// do not spell the ten-field literal out twice.
    pub fn empty() -> Self {
        Self {
            current: Vec::new(),
            previous: Vec::new(),
            weekday_radar: Vec::new(),
            weekday_radar_previous: Vec::new(),
            hourly: Vec::new(),
            hourly_previous: Vec::new(),
            station_pie: Vec::new(),
            per_station: Vec::new(),
            resolution: None,
        }
    }
}

/// One station's share over a window (pie chart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StationTotal {
    pub station_id: uuid::Uuid,
    pub total: i64,
}

/// The graphs restricted to a single station (nerd stats).
#[derive(Debug, Clone)]
pub struct PerStationSeries {
    pub station_id: uuid::Uuid,
    pub current: Vec<TimeBucket>,
    pub previous: Vec<TimeBucket>,
    /// Bikes per ISO weekday (1 = Mon .. 7 = Sun) over the current period.
    pub weekday_radar: Vec<WeekdayTotal>,
    /// Bikes per ISO weekday over the immediately preceding period (compare).
    pub weekday_radar_previous: Vec<WeekdayTotal>,
    /// Bikes per local hour of day over the current period.
    pub hourly: Vec<HourTotal>,
    /// Bikes per local hour of day over the immediately preceding period
    /// (compare).
    pub hourly_previous: Vec<HourTotal>,
}

// ---------------------------------------------------------------------------
// Geo bounds
// ---------------------------------------------------------------------------

/// A geographic bounding box (WGS84 decimal degrees) used to filter counting
/// stations by the currently visible map viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoBounds {
    pub min_latitude: f64,
    pub min_longitude: f64,
    pub max_latitude: f64,
    pub max_longitude: f64,
}

impl GeoBounds {
    /// Returns `true` when the box is well-formed, i.e. every axis spans a
    /// non-negative range (`min <= max`).
    pub fn is_valid(&self) -> bool {
        self.min_latitude <= self.max_latitude && self.min_longitude <= self.max_longitude
    }
}

pub mod service_port;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_timeframe_from_key_parses_every_stable_key() {
        for timeframe in GraphTimeframe::ALL {
            assert_eq!(
                GraphTimeframe::from_key(timeframe.as_str()),
                Some(timeframe),
                "{} should parse back to its timeframe",
                timeframe.as_str()
            );
        }
    }

    #[test]
    fn graph_timeframe_from_key_rejects_unknown_keys() {
        assert_eq!(GraphTimeframe::from_key("bogus"), None);
        assert_eq!(GraphTimeframe::from_key(""), None);
        // The "individual" custom range is not one of the fixed timeframes.
        assert_eq!(GraphTimeframe::from_key("individual"), None);
    }

    #[test]
    fn graph_resolution_from_key_parses_every_stable_key() {
        for resolution in GraphResolution::ALL {
            assert_eq!(
                GraphResolution::from_key(resolution.as_str()),
                Some(resolution),
                "{} should parse back to its resolution",
                resolution.as_str()
            );
        }
    }

    #[test]
    fn graph_resolution_from_key_rejects_unknown_keys() {
        assert_eq!(GraphResolution::from_key("bogus"), None);
        assert_eq!(GraphResolution::from_key(""), None);
        assert_eq!(GraphResolution::from_key("5m"), None);
        assert_eq!(GraphResolution::from_key("high"), None);
    }

    #[test]
    fn graph_resolution_maps_to_the_repository_bucket_granularity() {
        let check = |resolution: GraphResolution, expected: BucketGranularity| {
            assert_eq!(resolution.to_bucket_granularity(), expected);
        };
        check(
            GraphResolution::FifteenMinutes,
            BucketGranularity::Fixed { seconds: 15 * 60 },
        );
        check(
            GraphResolution::ThirtyMinutes,
            BucketGranularity::Fixed { seconds: 30 * 60 },
        );
        check(
            GraphResolution::Hour,
            BucketGranularity::Fixed { seconds: 60 * 60 },
        );
        check(GraphResolution::Day, BucketGranularity::Day);
        check(GraphResolution::Week, BucketGranularity::Week);
        check(GraphResolution::Month, BucketGranularity::Month);
        check(GraphResolution::Quarter, BucketGranularity::Quarter);
    }

    #[test]
    fn geo_bounds_is_valid_requires_both_axes_non_negative() {
        let valid = GeoBounds {
            min_latitude: 51.0,
            min_longitude: 7.0,
            max_latitude: 52.0,
            max_longitude: 8.0,
        };
        assert!(valid.is_valid());

        // A degenerate zero-span box is still valid.
        let zero = GeoBounds {
            min_latitude: 51.5,
            min_longitude: 7.5,
            max_latitude: 51.5,
            max_longitude: 7.5,
        };
        assert!(zero.is_valid());

        let inverted_lat = GeoBounds {
            min_latitude: 52.0,
            min_longitude: 7.0,
            max_latitude: 51.0,
            max_longitude: 8.0,
        };
        assert!(!inverted_lat.is_valid());

        let inverted_lng = GeoBounds {
            min_latitude: 51.0,
            min_longitude: 8.0,
            max_latitude: 52.0,
            max_longitude: 7.0,
        };
        assert!(!inverted_lng.is_valid());
    }

    #[test]
    fn graph_resolution_from_bucket_granularity_round_trips_every_token() {
        for resolution in GraphResolution::ALL {
            assert_eq!(
                GraphResolution::from_bucket_granularity(resolution.to_bucket_granularity()),
                Some(resolution),
                "{} should round-trip through its bucket granularity",
                resolution.as_str()
            );
        }
        // The 5-minute default of the day timeframe has no selectable token.
        assert_eq!(
            GraphResolution::from_bucket_granularity(BucketGranularity::Fixed { seconds: 300 }),
            None
        );
    }

    #[test]
    fn graph_resolution_at_least_picks_the_narrowest_covering_width() {
        assert_eq!(
            GraphResolution::at_least(300),
            GraphResolution::FifteenMinutes
        );
        assert_eq!(
            GraphResolution::at_least(15 * 60),
            GraphResolution::FifteenMinutes
        );
        assert_eq!(
            GraphResolution::at_least(20 * 60),
            GraphResolution::ThirtyMinutes
        );
        assert_eq!(GraphResolution::at_least(3600), GraphResolution::Hour);
        assert_eq!(GraphResolution::at_least(2 * 3600), GraphResolution::Day);
        assert_eq!(GraphResolution::at_least(86_400), GraphResolution::Day);
        assert_eq!(GraphResolution::at_least(2 * 86_400), GraphResolution::Week);
        assert_eq!(
            GraphResolution::at_least(14 * 86_400),
            GraphResolution::Month
        );
        assert_eq!(
            GraphResolution::at_least(400 * 86_400),
            GraphResolution::Quarter
        );
    }

    #[test]
    fn graph_timeframe_owns_the_period_resolution_table() {
        let levels = |timeframe: GraphTimeframe| {
            timeframe
                .resolution_options()
                .iter()
                .map(|option| (option.level, option.resolution.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            levels(GraphTimeframe::Day),
            vec![("high", "15m"), ("mid", "30m"), ("low", "hour")]
        );
        assert_eq!(
            levels(GraphTimeframe::Week),
            vec![("high", "30m"), ("mid", "hour"), ("low", "day")]
        );
        assert_eq!(
            levels(GraphTimeframe::Last30Days),
            vec![("high", "hour"), ("mid", "day"), ("low", "week")]
        );
        assert_eq!(
            levels(GraphTimeframe::Year),
            vec![("high", "day"), ("mid", "week"), ("low", "month")]
        );
        // A token only belongs to the periods that offer it as a slot.
        assert!(GraphTimeframe::Week.offers(GraphResolution::Day));
        assert!(!GraphTimeframe::Week.offers(GraphResolution::Week));
        assert!(!GraphTimeframe::Day.offers(GraphResolution::Quarter));
    }

    #[test]
    fn resolution_availability_filters_by_native_width() {
        // Daily source: only day-and-coarser slots survive on each period.
        assert!(!GraphTimeframe::Day.resolves(GraphResolution::Hour, Some(86_400)));
        assert!(GraphTimeframe::Week.resolves(GraphResolution::Day, Some(86_400)));
        assert!(GraphTimeframe::Year.resolves(GraphResolution::Month, Some(86_400)));
        // A quarter-hour source serves every slot of every fixed period.
        for timeframe in GraphTimeframe::ALL {
            for option in timeframe.resolution_options() {
                assert!(timeframe.resolves(option.resolution, Some(900)));
            }
        }
        // Unknown width never disables anything.
        assert!(GraphTimeframe::Day.resolves(GraphResolution::FifteenMinutes, None));
        assert_eq!(
            GraphTimeframe::Week.supported_tokens(Some(86_400)),
            vec!["day"]
        );
        // A monthly source leaves the day period with no available slot at all.
        assert!(
            GraphTimeframe::Day
                .supported_tokens(Some(86_400 * 28))
                .is_empty()
        );
    }

    #[test]
    fn resolution_widths_order_the_tiers() {
        assert!(GraphResolution::FifteenMinutes.is_finer_than(Some(3600)));
        assert!(!GraphResolution::Hour.is_finer_than(Some(3600)));
        assert!(!GraphResolution::FifteenMinutes.is_finer_than(None));
        assert_eq!(GraphResolution::Day.width_seconds(), 86_400);
        assert_eq!(GraphResolution::Quarter.width_seconds(), 90 * 86_400);
    }
}
