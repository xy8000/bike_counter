//! Parsers for the ScreenScraping mode: extract the embedded JSON from the
//! Next.js React Server Components (RSC) **Flight** stream.
//!
//! ## Flight transport
//!
//! The Flight stream is a newline-separated list of **records**, each of the
//! form `<id>:<json>` (e.g. `1c:[...,{"sites":[...]}...]`, `1e:[...]`).
//! Server-component JSX and repeated values are serialised with `"$"` reference
//! strings (`"$1c:props:…"`), but the data arrays we need — the station list
//! under `"sites"` and the daily series — are fully inlined JSON objects, so
//! they parse with plain `serde_json`.
//!
//! The stream was formerly served directly as `text/x-component` in response to
//! a request carrying the `RSC: 1` header. Since the 2026-10 rework the
//! dashboards 307-redirect (and then 404) such requests, and the same stream is
//! instead **inlined into the server-rendered HTML document** as escaped JSON in
//! `self.__next_f.push([1,"…"])` script calls. [`flight_stream`] unwraps it
//! (concatenating every chunk in document order, since one record may be split
//! across calls) and hands the plain stream to the line-oriented scan. A body
//! that is already a bare stream is passed through unchanged.
//!
//! Verified against `https://duesseldorf.eco-counter.com` and
//! `https://hessen-mobil.eco-counter.com` (2026-10-08):
//!
//! - home payload → one `"sites":[{...}]` array with the tenant's stations
//!   (`id`, `name`, `location`, `latitude`/`longitude`, `attributes` address,
//!   `travelModes`, …).
//! - detail payload → the daily series as a **standalone record holding a bare
//!   array** (`4d:[{"travelMode":"bike","data":[{"timestamp":"2025-01-01T00:00:00+01:00",
//!   "traffic":{"counts":18}}, …]}]`), one point per calendar day at **local
//!   midnight** (`…T00:00:00±hh:mm`). It used to be the object field
//!   `"chartData":[…]`; both shapes are accepted (see [`chart_entries`]). A site
//!   ships several series — the `bike` one, a `bike` summary without points, the
//!   direction-blind overall total and an `in`/`out` split — so the entry is
//!   chosen by rank, not by position (see [`entry_rank`]).
//!
//! The dashboard renders each day's start with the UTC offset in effect for the
//! date it shows, so on the day the clocks spring forward the *previous*
//! midnight (00:00 before 02:00) is still labelled with the post-transition
//! `+02:00` offset. [`parse_daily_series`] therefore ignores the encoded offset
//! and re-anchors every point at the site's **true local midnight** of the
//! calendar day it names — keeping consecutive daily intervals contiguous
//! instead of 23 h apart (which the database's overlap guard rejects).

use std::borrow::Cow;
use std::collections::HashMap;

use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Deserialize;

use crate::core::domain::data_source::provider_message::ProviderMessageSeverity;
use crate::core::domain::data_source::provider_port::{
    ChannelRecord, CountingStationRecord, ProviderMessageSink,
};

/// The daily value of one station for one calendar day.
#[derive(Debug, Clone)]
pub struct DailyValue {
    /// UTC instant of the local-midnight bucket start.
    pub timestamp: DateTime<Utc>,
    /// The site's daily count for that calendar day.
    pub value: i64,
}

/// A parsed station list plus the per-station channel records the provider
/// serves.
#[derive(Debug, Default)]
pub struct SiteIndex {
    pub stations: Vec<CountingStationRecord>,
    pub channels: Vec<ChannelRecord>,
    /// Station external ids (used to seed the measurement scanner).
    pub site_ids: Vec<String>,
}

/// The prefix of a Next.js `self.__next_f.push([…])` call that carries an
/// inlined Flight text chunk (`self.__next_f.push([1,"…"])`).
const FLIGHT_PUSH_MARKER: &str = "self.__next_f.push([";

/// Returns the React Server Components Flight stream carried by `body`.
///
/// * When `body` is already a bare stream (no `self.__next_f.push` marker — e.g.
///   the unit-test fixtures or a direct `text/x-component` response) it is
///   returned **as-is**.
/// * When `body` is a server-rendered HTML document it inlines the stream as
///   escaped JSON string arguments of `self.__next_f.push([1,"…"])` calls; every
///   chunk is JSON-decoded (undoing the `\"`/`\n` escaping) and concatenated in
///   document order. Concatenation before the line scan is essential because a
///   single record can be split across two calls.
///
/// Only chunks that decode to a JSON string are kept; other markers are skipped.
fn flight_stream(body: &str) -> Cow<'_, str> {
    if !body.contains(FLIGHT_PUSH_MARKER) {
        return Cow::Borrowed(body);
    }
    let bytes = body.as_bytes();
    let mut stream = String::new();
    let mut cursor = 0usize;
    let mut found = false;
    while let Some(offset) = body[cursor..].find(FLIGHT_PUSH_MARKER) {
        let after = cursor + offset + FLIGHT_PUSH_MARKER.len();
        // `push([<numeric id>,"<flight text>"])`: the first quote after the
        // marker opens the string argument, but only when the bytes in between
        // are the numeric id, a comma and optional whitespace. Otherwise (e.g. a
        // flush record) skip this marker instead of grabbing a far-away quote.
        let Some(quote) = body[after..].find('"').map(|rel| after + rel) else {
            break;
        };
        if !body[after..quote]
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b',' || b.is_ascii_whitespace())
        {
            cursor = after;
            continue;
        }
        // Scan the JSON string literal, honouring backslash escapes so a `\"`
        // inside the payload does not terminate it.
        let mut end = quote + 1;
        loop {
            match bytes.get(end) {
                Some(b'\\') => end += 2,
                Some(b'"') => break,
                Some(_) => end += 1,
                None => {
                    return if found {
                        Cow::Owned(stream)
                    } else {
                        Cow::Borrowed(body)
                    };
                }
            }
        }
        if let Ok(chunk) = serde_json::from_str::<String>(&body[quote..=end]) {
            stream.push_str(&chunk);
            found = true;
        }
        cursor = end + 1;
    }
    if found {
        Cow::Owned(stream)
    } else {
        Cow::Borrowed(body)
    }
}

/// Recursively searches a parsed RSC record for the first object field with
/// `key` (whose value is not null).
fn find_field(value: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(found) = map.get(key)
                && !found.is_null()
            {
                return Some(found.clone());
            }
            for child in map.values() {
                if let Some(found) = find_field(child, key) {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::Array(items) => {
            for item in items {
                if let Some(found) = find_field(item, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

/// Finds the first `key` field across every JSON record of a Flight payload,
/// unwrapping an HTML document first when necessary (see [`flight_stream`]).
pub fn first_field(payload: &str, key: &str) -> Result<serde_json::Value, String> {
    let payload = flight_stream(payload);
    for line in payload.lines() {
        let Some((_id, body)) = line.split_once(':') else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
            continue; // e.g. module-reference records `5:I[...]`
        };
        if let Some(found) = find_field(&value, key) {
            return Ok(found);
        }
    }
    Err(format!(
        "screen scraping: no '{key}' field found in the RSC payload"
    ))
}

// -- station list ------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawSite {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    latitude: Option<f64>,
    #[serde(default)]
    longitude: Option<f64>,
    #[serde(default)]
    location: Option<RawLocation>,
    #[serde(default)]
    attributes: Option<RawAttributes>,
    #[serde(rename = "travelModes", default)]
    travel_modes: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct RawLocation {
    #[serde(default)]
    lat: Option<f64>,
    #[serde(default)]
    lon: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAttributes {
    #[serde(default)]
    address_street: Option<String>,
    #[serde(default)]
    address_number: Option<String>,
    #[serde(default)]
    address_postcode: Option<String>,
    #[serde(default)]
    address_place: Option<String>,
}

/// Parses the station-list RSC payload into the index the provider serves.
///
/// Only sites that carry a `bike` travel mode are imported (a tenant page may
/// embed counters of other travel modes). The human address from `attributes`
/// becomes the station description; the dashboard's short code stays the name.
pub fn parse_site_list(
    payload: &str,
    timezone: &str,
    messages: Option<&(dyn ProviderMessageSink + Send + Sync)>,
) -> Result<SiteIndex, String> {
    let sites = first_field(payload, "sites")?
        .as_array()
        .ok_or_else(|| "screen scraping: 'sites' is not an array".to_string())?
        .clone();

    let mut index = SiteIndex::default();
    let mut seen: HashMap<String, ()> = HashMap::new();
    for element in &sites {
        let raw: RawSite = match serde_json::from_value(element.clone()) {
            Ok(site) => site,
            Err(error) => {
                emit(
                    messages,
                    ProviderMessageSeverity::Warning,
                    format!("screen scraping: skipped an unparsable site entry: {error}"),
                );
                continue;
            }
        };
        let Some(id) = raw.id else {
            continue;
        };
        // Keep only bicycle counters.
        if let Some(modes) = &raw.travel_modes
            && !modes.iter().any(|m| m.eq_ignore_ascii_case("bike"))
        {
            continue;
        }

        let external_id = id.to_string();
        if seen.insert(external_id.clone(), ()).is_some() {
            continue; // deduplicate the double-serialised site list
        }
        let name = raw
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&external_id);

        let (latitude, longitude) = {
            let has_ll = raw.latitude.is_some() || raw.longitude.is_some();
            if has_ll {
                (raw.latitude, raw.longitude)
            } else {
                (
                    raw.location.as_ref().and_then(|l| l.lat),
                    raw.location.as_ref().and_then(|l| l.lon),
                )
            }
        };

        index.stations.push(CountingStationRecord {
            external_id: external_id.clone(),
            name: name.to_string(),
            description: describe(&raw.attributes),
            latitude,
            longitude,
            timezone: timezone.to_string(),
            image_sha256: None,
        });
        // One cumulative daily channel per station (the site total).
        index.channels.push(ChannelRecord {
            external_id: external_id.clone(),
            counting_station_external_id: external_id.clone(),
            name: name.to_string(),
            description: String::new(),
        });
        index.site_ids.push(external_id);
    }

    index
        .stations
        .sort_by(|a, b| a.external_id.cmp(&b.external_id));
    index
        .channels
        .sort_by(|a, b| a.external_id.cmp(&b.external_id));
    index.site_ids.sort();
    Ok(index)
}

/// Composes a human address ("street no, postcode place") from the site's
/// `attributes`, or an empty string when nothing is available.
fn describe(attributes: &Option<RawAttributes>) -> String {
    let Some(a) = attributes else {
        return String::new();
    };
    let mut parts = Vec::new();
    let street = match (a.address_street.as_deref(), a.address_number.as_deref()) {
        (Some(street), Some(number)) if !number.is_empty() => format!("{street} {number}"),
        (Some(street), _) => street.to_string(),
        _ => String::new(),
    };
    if !street.is_empty() {
        parts.push(street);
    }
    let mut place = Vec::new();
    if let Some(postcode) = a.address_postcode.as_deref().filter(|p| !p.is_empty()) {
        place.push(postcode.to_string());
    }
    if let Some(city) = a.address_place.as_deref().filter(|c| !c.is_empty()) {
        place.push(city.to_string());
    }
    if !place.is_empty() {
        parts.push(place.join(" "));
    }
    parts.join(", ")
}

// -- daily series ------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawChartEntry {
    #[serde(rename = "travelMode", default)]
    travel_mode: Option<String>,
    /// Present on the split `in`/`out` series the dashboard also ships. Used
    /// only to keep those apart from the direction-blind overall total when
    /// ranking candidates; the adapter imports the `bike` series.
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    data: Vec<RawDailyPoint>,
}

#[derive(Debug, Deserialize)]
struct RawDailyPoint {
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    traffic: Option<RawTraffic>,
}

#[derive(Debug, Deserialize)]
struct RawTraffic {
    #[serde(default)]
    counts: Option<i64>,
}

/// Candidate daily-series entries of a detail payload.
///
/// Two shapes are accepted:
///
/// * the legacy object field `{"chartData":[{"travelMode":"bike","data":[…]}]}`,
///   used by the fixtures and any direct `text/x-component` response;
/// * the current standalone Flight record holding the bare list
///   (`4d:[{"travelMode":"bike","data":[…]}]`), which carries no field name at
///   all.
///
/// In the standalone case every record body that is an array of
/// `data`-carrying objects contributes, so the result does not depend on the
/// record order (it differs per tenant).
fn chart_entries(payload: &str) -> Result<Vec<RawChartEntry>, String> {
    if let Ok(value) = first_field(payload, "chartData") {
        let items = value
            .as_array()
            .ok_or_else(|| "screen scraping: 'chartData' is not an array".to_string())?;
        return Ok(items.iter().filter_map(parse_chart_entry).collect());
    }

    let entries = standalone_series_entries(payload);
    if entries.is_empty() {
        return Err("screen scraping: neither 'chartData' nor a standalone \
                    daily-series array found in the RSC payload"
            .to_string());
    }
    Ok(entries)
}

/// Collects the entries of every standalone series record of a Flight payload.
fn standalone_series_entries(payload: &str) -> Vec<RawChartEntry> {
    let stream = flight_stream(payload);
    let mut entries = Vec::new();
    for line in stream.lines() {
        let Some((_id, body)) = line.split_once(':') else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
            continue;
        };
        let mut arrays = Vec::new();
        collect_series_arrays(&value, &mut arrays);
        for array in arrays {
            entries.extend(array.iter().filter_map(parse_chart_entry));
        }
    }
    entries
}

/// Pushes every array of `data`-carrying objects found in `value`.
fn collect_series_arrays<'a>(
    value: &'a serde_json::Value,
    arrays: &mut Vec<&'a Vec<serde_json::Value>>,
) {
    match value {
        serde_json::Value::Array(items) => {
            if items.iter().any(has_data_array) {
                arrays.push(items);
            }
            for item in items {
                collect_series_arrays(item, arrays);
            }
        }
        serde_json::Value::Object(map) => {
            for child in map.values() {
                collect_series_arrays(child, arrays);
            }
        }
        _ => {}
    }
}

fn has_data_array(value: &serde_json::Value) -> bool {
    value.get("data").is_some_and(|data| data.is_array())
}

fn parse_chart_entry(value: &serde_json::Value) -> Option<RawChartEntry> {
    serde_json::from_value::<RawChartEntry>(value.clone()).ok()
}

/// Ranks a series candidate; higher wins.
///
/// One site ships several series and their record order differs per tenant
/// (Düsseldorf emits the overall total *before* the bike series), so "first
/// match" is not reliable. The bike series with points always wins, the
/// populated overall total is the fallback, and the summary record — which has
/// a `value` but no `data` — must never beat a populated series.
///
/// * `3` — the requested `bike` series with points;
/// * `2` — a populated series with neither `travelMode` nor `direction`, i.e.
///   the overall total;
/// * `1` — the `bike` summary record (no points);
/// * `0` — anything else, e.g. the `in`/`out` direction split.
fn entry_rank(entry: &RawChartEntry) -> u8 {
    let bike = entry
        .travel_mode
        .as_deref()
        .is_some_and(|mode| mode.eq_ignore_ascii_case("bike"));
    let populated = !entry.data.is_empty();
    match (
        bike,
        populated,
        entry.travel_mode.is_none(),
        entry.direction.is_none(),
    ) {
        (true, true, _, _) => 3,
        (false, true, true, true) => 2,
        (true, false, _, _) => 1,
        _ => 0,
    }
}

/// Picks the entry to import: the highest-ranked one, the first occurrence
/// winning a tie.
///
/// When no candidate ranks above `0`, a lone series is still accepted (the
/// historical fallback for a site without a `bike` series); an ambiguous set
/// yields `None`, which the caller reports as an empty series.
fn select_series_entry(entries: &[RawChartEntry]) -> Option<&RawChartEntry> {
    let best_rank = entries.iter().map(entry_rank).max()?;
    if best_rank == 0 {
        return if entries.len() == 1 {
            entries.first()
        } else {
            None
        };
    }
    entries.iter().find(|entry| entry_rank(entry) == best_rank)
}

/// Parses the daily-series RSC payload into one [`DailyValue`] per calendar day.
///
/// The site's series for the requested travel mode is chosen; a site without a
/// `bike` series yields an empty list. Points without a resolvable timestamp or
/// count are dropped (the site simply has no data for that day).
///
/// Every point is **re-anchored at the true local midnight** of the calendar day
/// it names in `timezone`. Daily points always state their wall-clock start as
/// `…T00:00:00`; the encoded UTC offset is that of the date the dashboard is
/// rendering, so around the spring-forward transition the midnight *before* the
/// 02:00 jump is labelled with the post-transition `+02:00` offset. Trusting
/// the calendar date (not the offset) keeps consecutive daily intervals
/// contiguous — never 23 h apart — so they stay acceptable to the database's
/// per-channel daily overlap guard.
pub fn parse_daily_series(payload: &str, timezone: &Tz) -> Result<Vec<DailyValue>, String> {
    let entries = chart_entries(payload)?;

    let mut values = Vec::new();
    if let Some(entry) = select_series_entry(&entries) {
        for point in &entry.data {
            let Some(text) = point.timestamp.as_deref() else {
                continue;
            };
            let Ok(parsed) = DateTime::parse_from_rfc3339(text) else {
                continue;
            };
            let Some(counts) = point.traffic.as_ref().and_then(|t| t.counts) else {
                continue;
            };
            let local = parsed.naive_local();
            let timestamp = if local.time() == NaiveTime::from_hms_opt(0, 0, 0).unwrap() {
                // The point names a calendar day at local midnight: ignore the
                // possibly off-by-DST offset label and anchor at the day's true
                // local midnight in the site's timezone.
                match timezone.from_local_datetime(&local).single() {
                    Some(midnight) => midnight.with_timezone(&Utc),
                    // Local midnight always exists under real DST rules
                    // (transitions happen at 02:00/03:00); drop defensively.
                    None => continue,
                }
            } else {
                // Unexpected sub-day point (never produced for `granularity=P1D`):
                // keep its encoded instant untouched.
                parsed.with_timezone(&Utc)
            };
            values.push(DailyValue {
                timestamp,
                value: counts,
            });
        }
    }
    Ok(values)
}

fn emit(
    messages: Option<&(dyn ProviderMessageSink + Send + Sync)>,
    severity: ProviderMessageSeverity,
    message: String,
) {
    if let Some(messages) = messages {
        let _ = messages.provider_event_occurred(severity, &message);
    }
}
