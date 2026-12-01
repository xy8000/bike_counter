//! HTTP handlers for the BFF API.
//!
//! The BFF composes multiple core services (counting stations for the map,
//! station summaries for the sidebar/search, the global summary for the header,
//! the station overview page and the asset stream) but keeps the domain services
//! decoupled and single-purpose.
//!
//! The station detail and station-summary pages are served as a light **page
//! shell** (metadata + HATEOAS `_links`) plus **per-card sub-resources**
//! (overview, one timeframe of graphs, monthly totals). The windowed
//! sub-resources take an optional `as_of` reference time that pins their windows,
//! making each response a pure function of its URL (and therefore cacheable).

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Json, Response};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::adapter::driving::bff::cache::{CachePolicy, cached_json};
use crate::adapter::driving::bff::dto::{
    ActionDto, AsOfQueryParams, BffDataSourceDetailDto, BffDataSourceImportDto,
    BffDataSourceImportsDto, BffDataSourceImportsQueryParams, BffDataSourceListDto,
    BffDataSourceListItemDto, BffDataSourceStationsDto, BffDataSourceStatusDto,
    BffStationQueryParams, BffStationSummaryQueryParams, ChannelRefDto, DatabaseStorageDto,
    GlobalSummaryDto, GlobalSummaryQueryParams, MonthlyTotalsDto, PeriodGraphsDto, SidebarShellDto,
    SidebarStationDto, SidebarStatsDto, StationDetailPageDto, StationIdentityDto, StationMapDto,
    StationMapListDto, StationOverviewDto, StationOverviewStatsDto, StationSearchDto,
    StationStatusDto, StationSummaryDto, StationsSummaryOverviewDto, StationsSummaryPageDto,
    SummaryPeriodGraphsDto, VersionDto, resolution_capabilities,
};
use crate::adapter::driving::rest::dto::{ErrorResponseDto, LinkDto};
use crate::adapter::driving::rest::handlers::{AppState, blocking, map_domain_error};
use crate::core::domain::assets::asset::AssetOrigin;
use crate::core::domain::assets::asset::value_objects::AssetId;
use crate::core::domain::counting_stations::counting_station::CountingStation;
use crate::core::domain::counting_stations::counting_station::value_objects::Id;
use crate::core::domain::data_source::data_source::value_objects as data_source_vo;
use crate::core::domain::data_source::import_run::DataImportRun;
use crate::core::domain::error::DomainError;
use crate::core::domain::station_analytics::{GeoBounds, GraphResolution, GraphTimeframe};

/// Converts the four optional bounds into a validated `GeoBounds`.
///
/// - All four absent -> `Ok(None)`.
/// - All four present -> `Ok(Some(bounds))`, rejecting inverted axes.
/// - A partial set -> `Err(InvalidQuery)`.
fn parse_bounds(params: &BffStationQueryParams) -> Result<Option<GeoBounds>, DomainError> {
    match (
        params.min_lat,
        params.min_lng,
        params.max_lat,
        params.max_lng,
    ) {
        (None, None, None, None) => Ok(None),
        (Some(min_latitude), Some(min_longitude), Some(max_latitude), Some(max_longitude)) => {
            let bounds = GeoBounds {
                min_latitude,
                min_longitude,
                max_latitude,
                max_longitude,
            };
            if !bounds.is_valid() {
                return Err(DomainError::InvalidQuery(
                    "bounds must be ordered: min_lat <= max_lat and min_lng <= max_lng".to_string(),
                ));
            }
            Ok(Some(bounds))
        }
        _ => Err(DomainError::InvalidQuery(
            "provide all four bounds (min_lat, min_lng, max_lat, max_lng) or none".to_string(),
        )),
    }
}

/// Requires all four bounds to be present and valid; used by the map and the
/// sidebar endpoints which only make sense for the current map viewport.
fn parse_required_bounds(params: &BffStationQueryParams) -> Result<GeoBounds, DomainError> {
    match parse_bounds(params)? {
        Some(bounds) => Ok(bounds),
        None => Err(DomainError::InvalidQuery(
            "all four bounds (min_lat, min_lng, max_lat, max_lng) are required".to_string(),
        )),
    }
}

/// The reference time of a windowed sub-resource: the optional `as_of` query
/// parameter, else the server's current time.
fn as_of_or_now(as_of: Option<DateTime<Utc>>) -> DateTime<Utc> {
    as_of.unwrap_or_else(Utc::now)
}

/// RFC 3339 with a `Z` suffix for UTC. The default `to_rfc3339()` emits
/// `+00:00`, whose `+` would be decoded as a space in a query string and fail
/// to parse — the `Z` form is URL-safe.
fn as_of_query(as_of: DateTime<Utc>) -> String {
    as_of.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Validates the optional custom `from`/`to` range of a graphs query (the
/// "Individual" timeframe): both or neither must be present, and `from` must be
/// before `to`. `Ok(None)` means the fixed `{timeframe}` path applies.
#[allow(clippy::type_complexity)]
fn parse_custom_range(
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
) -> Result<Option<(DateTime<Utc>, DateTime<Utc>)>, DomainError> {
    match (from, to) {
        (Some(from), Some(to)) => {
            if from >= to {
                return Err(DomainError::InvalidQuery(
                    "from must be before to".to_string(),
                ));
            }
            Ok(Some((from, to)))
        }
        (None, None) => Ok(None),
        _ => Err(DomainError::InvalidQuery(
            "provide both 'from' and 'to' or neither".to_string(),
        )),
    }
}

/// Validates the optional `resolution` query parameter of a graphs query,
/// mapping its stable string key to a [`GraphResolution`]. `Ok(None)` when the
/// parameter is absent (the timeframe's default bucket granularity applies); an
/// unknown key is an `InvalidQuery` (400).
fn parse_resolution(resolution: Option<String>) -> Result<Option<GraphResolution>, DomainError> {
    match resolution {
        Some(key) => GraphResolution::from_key(&key)
            .map(Some)
            .ok_or_else(|| DomainError::InvalidQuery(format!("unknown resolution '{key}'"))),
        None => Ok(None),
    }
}

/// Builds and validates the `GeoBounds` of a summary query (all four bounds are
/// required and ordered).
fn summary_bounds(params: &BffStationSummaryQueryParams) -> Result<GeoBounds, DomainError> {
    let bounds = GeoBounds {
        min_latitude: params.min_lat,
        min_longitude: params.min_lng,
        max_latitude: params.max_lat,
        max_longitude: params.max_lng,
    };
    if !bounds.is_valid() {
        return Err(DomainError::InvalidQuery(
            "bounds must be ordered: min_lat <= max_lat and min_lng <= max_lng".to_string(),
        ));
    }
    Ok(bounds)
}

/// Resolves a station's image URL: its linked asset, else the built-in default.
async fn station_image_url(
    state: &AppState,
    station: &CountingStation,
) -> Result<String, (StatusCode, Json<ErrorResponseDto>)> {
    let asset_service = state.asset_service.clone();
    let linked = match station.image_asset_id {
        Some(asset_id) => {
            let service = asset_service.clone();
            blocking(move || service.find_by_id(asset_id))
                .await
                .map_err(map_domain_error)?
        }
        None => None,
    };
    let image_asset = match linked {
        Some(asset) => asset,
        None => blocking(move || asset_service.default_asset())
            .await
            .map_err(map_domain_error)?,
    };
    Ok(format!("/api/bff/assets/{}/content", image_asset.id.0))
}

/// The bounds as a `min_lat=…&min_lng=…&max_lat=…&max_lng=…` query string.
fn bounds_query(bounds: GeoBounds) -> String {
    format!(
        "min_lat={}&min_lng={}&max_lat={}&max_lng={}",
        bounds.min_latitude, bounds.min_longitude, bounds.max_latitude, bounds.max_longitude
    )
}

/// Resolves image URLs for a batch of stations in **one** asset lookup.
///
/// The built-in default asset is resolved once and reused for every station
/// without a linked asset; every distinct linked asset is fetched in a single
/// `find_by_ids` round trip (missing/stale links fall back to the default). This
/// used to issue one blocking lookup per distinct asset, so a map pan with many
/// stations paid N+1 database round trips.
async fn station_image_urls(
    asset_service: std::sync::Arc<dyn crate::core::domain::assets::service_port::AssetServicePort>,
    stations: &[CountingStation],
) -> Result<HashMap<Uuid, String>, (StatusCode, Json<ErrorResponseDto>)> {
    let default_asset = {
        let service = asset_service.clone();
        blocking(move || service.default_asset())
            .await
            .map_err(map_domain_error)?
    };
    let default_url = format!("/api/bff/assets/{}/content", default_asset.id.0);

    let mut linked_ids: Vec<AssetId> = stations
        .iter()
        .filter_map(|station| station.image_asset_id)
        .collect();
    linked_ids.sort_unstable_by_key(|asset_id| asset_id.0);
    linked_ids.dedup_by(|left, right| left.0 == right.0);

    let existing: HashSet<Uuid> = if linked_ids.is_empty() {
        HashSet::new()
    } else {
        blocking(move || asset_service.find_by_ids(&linked_ids))
            .await
            .map_err(map_domain_error)?
            .into_iter()
            .map(|asset| asset.id.0)
            .collect()
    };

    Ok(stations
        .iter()
        .map(|station| {
            let url = match station.image_asset_id {
                Some(asset_id) if existing.contains(&asset_id.0) => {
                    format!("/api/bff/assets/{}/content", asset_id.0)
                }
                _ => default_url.clone(),
            };
            (station.id.0, url)
        })
        .collect())
}

#[utoipa::path(
    get,
    path = "/api/bff/stations",
    tag = "BFF API",
    params(BffStationQueryParams),
    responses(
        (status = 200, description = "Counting-station map markers inside the bounding box (only positioned stations)", body = StationMapListDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 400, description = "Invalid or missing bounds", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn list_bff_stations(
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(params): Query<BffStationQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let bounds = parse_required_bounds(&params).map_err(map_domain_error)?;
    // The bounds filter is pushed into the repository (`list_in_bounds`), so a
    // map move only loads the stations inside the viewport.
    let service = state.counting_station_service.clone();
    let stations = blocking(move || {
        service.list_in_bounds(
            bounds.min_latitude,
            bounds.min_longitude,
            bounds.max_latitude,
            bounds.max_longitude,
        )
    })
    .await
    .map_err(map_domain_error)?;

    let items = stations
        .into_iter()
        .filter_map(|station| {
            station.coordinates.map(|coords| StationMapDto {
                id: station.id.0,
                name: station.name.0,
                latitude: coords.latitude,
                longitude: coords.longitude,
                status: station.status.into(),
            })
        })
        .collect();

    let dto = StationMapListDto { items };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

#[utoipa::path(
    get,
    path = "/api/bff/stations/sidebar",
    tag = "BFF API",
    params(BffStationQueryParams),
    responses(
        (status = 200, description = "Sidebar shell: station identities + image_url + visible/global counter + stats link", body = SidebarShellDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 400, description = "Invalid or missing bounds", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_stations_sidebar(
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(params): Query<BffStationQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let bounds = parse_required_bounds(&params).map_err(map_domain_error)?;

    // The shell is the cheap half: identity only, no measurement aggregation, so
    // the sidebar renders the image + name immediately.
    let analytics_service = state.station_analytics_service.clone();
    let stations = blocking(move || analytics_service.sidebar_shell(bounds))
        .await
        .map_err(map_domain_error)?;

    let station_service = state.counting_station_service.clone();
    let total_count = blocking(move || station_service.count_all())
        .await
        .map_err(map_domain_error)?;

    let image_urls = station_image_urls(state.asset_service.clone(), &stations).await?;
    let visible_count = stations.len();
    let items = stations
        .into_iter()
        .map(|station| SidebarStationDto {
            id: station.id.0,
            name: station.name.0,
            description: station.description.0,
            latitude: station.coordinates.map(|c| c.latitude),
            longitude: station.coordinates.map(|c| c.longitude),
            image_url: image_urls.get(&station.id.0).cloned().unwrap_or_default(),
        })
        .collect();

    let mut links = HashMap::new();
    links.insert(
        "self".to_string(),
        LinkDto::new(format!(
            "/api/bff/stations/sidebar?{}",
            bounds_query(bounds)
        )),
    );
    links.insert(
        "stats".to_string(),
        LinkDto::new(format!(
            "/api/bff/stations/sidebar/stats?{}",
            bounds_query(bounds)
        )),
    );

    let dto = SidebarShellDto {
        items,
        visible_count,
        total_count,
        links,
    };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

/// The per-station stats of the sidebar: the channel count and the bikes
/// measured on the previous complete local day, for every station inside the
/// bounds. The expensive half of the sidebar, fetched in parallel with the
/// shell's rendering.
#[utoipa::path(
    get,
    path = "/api/bff/stations/sidebar/stats",
    tag = "BFF API",
    params(BffStationQueryParams),
    responses(
        (status = 200, description = "Per-station stats (channel count + bikes last day) inside the bounding box", body = SidebarStatsDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 400, description = "Invalid or missing bounds", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_stations_sidebar_stats(
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(params): Query<BffStationQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let bounds = parse_required_bounds(&params).map_err(map_domain_error)?;
    let now = chrono::Utc::now();

    let analytics_service = state.station_analytics_service.clone();
    let stats = blocking(move || analytics_service.sidebar_stats(bounds, now))
        .await
        .map_err(map_domain_error)?;

    let dto = SidebarStatsDto {
        items: stats.into_iter().map(Into::into).collect(),
    };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

#[utoipa::path(
    get,
    path = "/api/bff/stations/search",
    tag = "BFF API",
    responses(
        (status = 200, description = "All counting-station summaries plus the possible actions (find on map, open detail)", body = StationSearchDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_stations_search(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let now = chrono::Utc::now();
    let service = state.station_analytics_service.clone();
    let summaries = blocking(move || service.summaries(None, now))
        .await
        .map_err(map_domain_error)?;

    // Resolve each station's image URL (linked asset, else the built-in bike-icon
    // default) so the search dialog can show a thumbnail per result row.
    let stations: Vec<CountingStation> = summaries
        .iter()
        .map(|summary| summary.station.clone())
        .collect();
    let image_urls = station_image_urls(state.asset_service.clone(), &stations).await?;
    let mut items: Vec<StationSummaryDto> =
        summaries.into_iter().map(StationSummaryDto::from).collect();
    for dto in &mut items {
        dto.image_url = image_urls.get(&dto.station.id).cloned().unwrap_or_default();
    }

    let mut actions = HashMap::new();
    actions.insert("find_on_map".to_string(), ActionDto { enabled: true });
    actions.insert("open_detail".to_string(), ActionDto { enabled: true });

    let dto = StationSearchDto { items, actions };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

/// Parses the comma-separated `exclude` station ids into their value objects,
/// rejecting non-UUID entries.
fn parse_exclude(raw: &Option<String>) -> Result<Vec<Id>, DomainError> {
    match raw.as_deref() {
        None | Some("") => Ok(Vec::new()),
        Some(raw) => raw
            .split(',')
            .map(|part| {
                Uuid::parse_str(part.trim()).map(Id).map_err(|_| {
                    DomainError::InvalidQuery(format!("invalid station id '{part}' in exclude"))
                })
            })
            .collect(),
    }
}

/// The HATEOAS `_links` of the detail page shell, embedding the reference time
/// on the windowed sub-resources.
fn detail_page_links(id: Uuid, as_of: DateTime<Utc>) -> HashMap<String, LinkDto> {
    let base = format!("/api/bff/station-detail/{id}");
    let query = format!("?as_of={}", as_of_query(as_of));
    let mut links = HashMap::new();
    links.insert("self".to_string(), LinkDto::new(base.clone()));
    links.insert(
        "overview".to_string(),
        LinkDto::new(format!("{base}/overview{query}")),
    );
    for timeframe in GraphTimeframe::ALL {
        links.insert(
            format!("graphs_{}", timeframe.as_str()),
            LinkDto::new(format!("{base}/graphs/{}{query}", timeframe.as_str())),
        );
    }
    links.insert(
        "monthly".to_string(),
        LinkDto::new(format!("{base}/monthly{query}")),
    );
    links
}

/// The **page-shell** payload for the detail page: the station metadata +
/// channels the layout needs, plus HATEOAS links to each stats-card
/// sub-resource. The stats cards are fetched separately.
#[utoipa::path(
    get,
    path = "/api/bff/station-detail/{id}",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Counting-station id"),
        AsOfQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Station detail page shell with HATEOAS links to the stats cards", body = StationDetailPageDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 404, description = "Station not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_station_detail_page(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(params): Query<AsOfQueryParams>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let now = as_of_or_now(params.as_of);
    let analytics_service = state.station_analytics_service.clone();
    let page = blocking(move || analytics_service.detail_page(Id(id), now))
        .await
        .map_err(map_domain_error)?;

    let image_url = station_image_url(&state, &page.station).await?;
    let channels = page
        .channels
        .iter()
        .map(|channel| ChannelRefDto {
            id: channel.id.0,
            name: channel.name.0.clone(),
        })
        .collect();

    let dto = StationDetailPageDto {
        station: station_identity(
            &page.station,
            page.channels.len(),
            image_url,
            page.last_update,
        ),
        resolution_seconds: page.resolution_seconds,
        resolutions: resolution_capabilities(page.resolution_seconds),
        channels,
        links: detail_page_links(id, now),
    };
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// The overview stats card of the detail page (all-time total + four metrics).
#[utoipa::path(
    get,
    path = "/api/bff/station-detail/{id}/overview",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Counting-station id"),
        AsOfQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Station overview stats (all-time total + four metrics)", body = StationOverviewStatsDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 404, description = "Station not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_station_detail_overview(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(params): Query<AsOfQueryParams>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let now = as_of_or_now(params.as_of);
    let exclude_new_stations = params.exclude_new_stations;
    let service = state.station_analytics_service.clone();
    let stats = blocking(move || service.detail_overview_stats(Id(id), now, exclude_new_stations))
        .await
        .map_err(map_domain_error)?;
    let dto = StationOverviewStatsDto::from(stats);
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// The graph data for one selectable timeframe of the detail page (aggregate
/// series + radars + channel pie + per-channel nerd stats).
#[utoipa::path(
    get,
    path = "/api/bff/station-detail/{id}/graphs/{timeframe}",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Counting-station id"),
        ("timeframe" = String, Path, description = "One of day | week | last_30_days | year (ignored when the Individual from/to range is given)"),
        AsOfQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Graph data for one timeframe", body = PeriodGraphsDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 400, description = "Unknown timeframe", body = ErrorResponseDto),
        (status = 409, description = "The requested resolution is not available for the station's period/source", body = ErrorResponseDto),
        (status = 404, description = "Station not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_station_detail_graphs(
    headers: HeaderMap,
    Path((id, timeframe)): Path<(Uuid, String)>,
    Query(params): Query<AsOfQueryParams>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let now = as_of_or_now(params.as_of);
    let exclude_new_stations = params.exclude_new_stations;
    let resolution = parse_resolution(params.resolution).map_err(map_domain_error)?;
    let service = state.station_analytics_service.clone();
    let graphs = match parse_custom_range(params.from, params.to).map_err(map_domain_error)? {
        // Custom "Individual" range: the `{timeframe}` path segment is ignored.
        Some((from, to)) => blocking(move || {
            service.detail_graphs_custom(Id(id), from, to, resolution, now, exclude_new_stations)
        })
        .await
        .map_err(map_domain_error)?,
        None => {
            let Some(timeframe) = GraphTimeframe::from_key(&timeframe) else {
                return Err(map_domain_error(DomainError::InvalidQuery(format!(
                    "unknown timeframe '{timeframe}'"
                ))));
            };
            blocking(move || {
                service.detail_graphs_timeframe(
                    Id(id),
                    timeframe,
                    resolution,
                    now,
                    exclude_new_stations,
                )
            })
            .await
            .map_err(map_domain_error)?
        }
    };
    let dto = PeriodGraphsDto::from(graphs);
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// The monthly totals card of the detail page (whole-history monthly bar chart).
#[utoipa::path(
    get,
    path = "/api/bff/station-detail/{id}/monthly",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Counting-station id"),
        AsOfQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Monthly totals over the whole history", body = MonthlyTotalsDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 404, description = "Station not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_station_detail_monthly(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(params): Query<AsOfQueryParams>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    // Honor `as_of` like the other windowed cards so the monthly totals are a
    // pure function of the URL (and therefore cacheable).
    let now = as_of_or_now(params.as_of);
    let service = state.station_analytics_service.clone();
    let monthly = blocking(move || service.detail_monthly(Id(id), now))
        .await
        .map_err(map_domain_error)?;
    let dto = MonthlyTotalsDto::from(monthly);
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

#[utoipa::path(
    get,
    path = "/api/bff/global-summary",
    tag = "BFF API",
    params(
        GlobalSummaryQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Whole-system statistics (all stations, channels, bikes and last update)", body = GlobalSummaryDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=60, stale-while-revalidate=300 (changes as provider imports land)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_global_summary(
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(params): Query<GlobalSummaryQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let now = chrono::Utc::now();
    let exclude_new_stations = params.exclude_new_stations;
    let service = state.station_analytics_service.clone();
    let summary = blocking(move || service.global_summary(now, exclude_new_stations))
        .await
        .map_err(map_domain_error)?;

    let dto = GlobalSummaryDto {
        station_count: summary.station_count,
        channel_count: summary.channel_count,
        bikes_last_day_total: summary.bikes_last_day_total,
        last_update: summary.last_update,
    };
    Ok(cached_json(&dto, CachePolicy::ShortLived, &headers))
}

#[utoipa::path(
    get,
    path = "/api/bff/version",
    tag = "BFF API",
    responses(
        (status = 200, description = "Backend application version", body = VersionDto)
    )
)]
pub async fn get_bff_version() -> Json<VersionDto> {
    Json(VersionDto {
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

/// The storage footprint shown in the header info dialog: the whole database
/// plus its biggest tables, in bytes.
///
/// The sizes come from the Postgres catalogs, so the request is a handful of
/// catalog reads regardless of how many measurements the tables hold. A role
/// that may not read the catalogs answers `503` (the dialog shows
/// "Unavailable"), never a generic `500`.
#[utoipa::path(
    get,
    path = "/api/bff/storage",
    tag = "BFF API",
    responses(
        (status = 200, description = "Database storage footprint: total size plus the biggest tables (bytes)", body = DatabaseStorageDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=60, stale-while-revalidate=300 (sizes move slowly)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 503, description = "The database role may not read the storage catalogs", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_database_storage(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let service = state.database_storage_service.clone();
    let footprint = blocking(move || service.footprint())
        .await
        .map_err(map_domain_error)?;
    Ok(cached_json(
        &DatabaseStorageDto::from(footprint),
        CachePolicy::ShortLived,
        &headers,
    ))
}

/// Builds the identity block the two station "shell" payloads share
/// ([`StationIdentityDto`]): the raw station fields plus the channel count, the
/// image URL and the last successful update. Both handlers used to spell the
/// eight-field literal out twice.
fn station_identity(
    station: &CountingStation,
    channel_count: usize,
    image_url: String,
    last_update: Option<DateTime<Utc>>,
) -> StationIdentityDto {
    StationIdentityDto {
        id: station.id.0,
        name: station.name.0.clone(),
        description: station.description.0.clone(),
        latitude: station.coordinates.map(|coordinates| coordinates.latitude),
        longitude: station.coordinates.map(|coordinates| coordinates.longitude),
        channel_count,
        image_url,
        last_update,
    }
}

/// The **page-shaped** overview payload for one counting station: everything the
/// overview panel needs to render, and only that page. The image URL is resolved
/// from the station's linked asset (falling back to the built-in default).
#[utoipa::path(
    get,
    path = "/api/bff/station-overview/{id}",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Counting-station id")
    ),
    responses(
        (status = 200, description = "Station overview shell (identity + stats link)", body = StationOverviewDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 404, description = "Station not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_station_overview(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let analytics_service = state.station_analytics_service.clone();
    let overview = blocking(move || analytics_service.overview_shell(Id(id)))
        .await
        .map_err(map_domain_error)?;

    let image_url = station_image_url(&state, &overview.station).await?;
    let mut links = HashMap::new();
    links.insert(
        "self".to_string(),
        LinkDto::new(format!("/api/bff/station-overview/{}", id)),
    );
    links.insert(
        "stats".to_string(),
        LinkDto::new(format!("/api/bff/station-overview/{id}/stats")),
    );
    let dto = StationOverviewDto {
        station: station_identity(
            &overview.station,
            overview.channel_count,
            image_url,
            overview.last_update,
        ),
        detail_url: format!("/stations/{}", overview.station.id.0),
        links,
    };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

/// The overview stats card: the all-time total and the four trend metrics,
/// returned by `GET /api/bff/station-overview/{id}/stats` (reuses the same
/// `detail_overview_stats` computation as the detail page's overview card).
#[utoipa::path(
    get,
    path = "/api/bff/station-overview/{id}/stats",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Counting-station id"),
        AsOfQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Station overview stats (all-time total + four metrics)", body = StationOverviewStatsDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 404, description = "Station not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_station_overview_stats(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(params): Query<AsOfQueryParams>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    // The station-overview panel (map popup) uses the same computation as the
    // detail page's overview card and honors the same `as_of` and Bike-Trends
    // `exclude_new_stations` settings, so the popup and the detail page agree.
    let now = as_of_or_now(params.as_of);
    let exclude_new_stations = params.exclude_new_stations;
    let analytics_service = state.station_analytics_service.clone();
    let stats = blocking(move || {
        analytics_service.detail_overview_stats(Id(id), now, exclude_new_stations)
    })
    .await
    .map_err(map_domain_error)?;
    let dto = StationOverviewStatsDto::from(stats);
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// The HATEOAS `_links` of the summary page shell: bounds on every sub-resource
/// and the reference time on the windowed ones. The frontend appends
/// `&exclude=...` from its local disabled state.
fn summary_page_links(bounds: GeoBounds, as_of: DateTime<Utc>) -> HashMap<String, LinkDto> {
    let bounds_query = format!(
        "?min_lat={}&min_lng={}&max_lat={}&max_lng={}",
        bounds.min_latitude, bounds.min_longitude, bounds.max_latitude, bounds.max_longitude
    );
    let base = "/api/bff/stations/summary";
    let windowed_query = format!("{bounds_query}&as_of={}", as_of_query(as_of));
    let mut links = HashMap::new();
    links.insert(
        "self".to_string(),
        LinkDto::new(format!("{base}{bounds_query}")),
    );
    links.insert(
        "overview".to_string(),
        LinkDto::new(format!("{base}/overview{windowed_query}")),
    );
    for timeframe in GraphTimeframe::ALL {
        links.insert(
            format!("graphs_{}", timeframe.as_str()),
            LinkDto::new(format!(
                "{base}/graphs/{}{windowed_query}",
                timeframe.as_str()
            )),
        );
    }
    links.insert(
        "monthly".to_string(),
        LinkDto::new(format!("{base}/monthly{windowed_query}")),
    );
    links
}

/// The **page-shell** payload for the station-summary page: the fallback image,
/// every positioned station inside the bounds (for the interactive map + toggle)
/// and the last update, plus the HATEOAS links to each stats-card sub-resource.
/// The aggregated stats live in the sub-resources (they depend on the exclude
/// set).
#[utoipa::path(
    get,
    path = "/api/bff/stations/summary",
    tag = "BFF API",
    params(
        BffStationSummaryQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Summary page shell (station list + HATEOAS links to the stats cards)", body = StationsSummaryPageDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 400, description = "Invalid or missing bounds / exclude ids", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_stations_summary_page(
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(params): Query<BffStationSummaryQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let bounds = GeoBounds {
        min_latitude: params.min_lat,
        min_longitude: params.min_lng,
        max_latitude: params.max_lat,
        max_longitude: params.max_lng,
    };
    if !bounds.is_valid() {
        return Err(map_domain_error(DomainError::InvalidQuery(
            "bounds must be ordered: min_lat <= max_lat and min_lng <= max_lng".to_string(),
        )));
    }
    let now = as_of_or_now(params.as_of);

    let service = state.station_analytics_service.clone();
    let page = blocking(move || service.stations_summary_page(bounds, now))
        .await
        .map_err(map_domain_error)?;

    // The summary page's hero image is always the built-in fallback (it shows a
    // group of stations, not one station's image).
    let asset_service = state.asset_service.clone();
    let image_asset = blocking(move || asset_service.default_asset())
        .await
        .map_err(map_domain_error)?;

    let dto = StationsSummaryPageDto {
        image_url: format!("/api/bff/assets/{}/content", image_asset.id.0),
        stations: page.stations.into_iter().map(Into::into).collect(),
        resolution_seconds: page.resolution_seconds,
        resolutions: resolution_capabilities(page.resolution_seconds),
        last_update: page.last_update,
        links: summary_page_links(bounds, now),
    };
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// The overview stats card of the summary page (aggregated channel count +
/// all-time total + four metrics over the included stations).
#[utoipa::path(
    get,
    path = "/api/bff/stations/summary/overview",
    tag = "BFF API",
    params(
        BffStationSummaryQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Aggregated overview stats of the included stations", body = StationsSummaryOverviewDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 400, description = "Invalid or missing bounds / exclude ids", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_stations_summary_overview(
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(params): Query<BffStationSummaryQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let bounds = summary_bounds(&params).map_err(map_domain_error)?;
    let exclude = parse_exclude(&params.exclude).map_err(map_domain_error)?;
    let now = as_of_or_now(params.as_of);
    let exclude_new_stations = params.exclude_new_stations;

    let service = state.station_analytics_service.clone();
    let stats = blocking(move || {
        service.stations_summary_overview(bounds, &exclude, now, exclude_new_stations)
    })
    .await
    .map_err(map_domain_error)?;
    let dto = StationsSummaryOverviewDto::from(stats);
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// The graph data for one selectable timeframe of the summary page (aggregate
/// series + radars + station pie + per-station nerd stats).
#[utoipa::path(
    get,
    path = "/api/bff/stations/summary/graphs/{timeframe}",
    tag = "BFF API",
    params(
        ("timeframe" = String, Path, description = "One of day | week | last_30_days | year (ignored when the Individual from/to range is given)"),
        BffStationSummaryQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Graph data for one timeframe over the included stations", body = SummaryPeriodGraphsDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 400, description = "Invalid or missing bounds / exclude ids / unknown timeframe", body = ErrorResponseDto),
        (status = 409, description = "The requested resolution is not available for the selected stations' period/source", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_stations_summary_graphs(
    headers: HeaderMap,
    Path(timeframe): Path<String>,
    State(state): State<AppState>,
    Query(params): Query<BffStationSummaryQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let bounds = summary_bounds(&params).map_err(map_domain_error)?;
    let exclude = parse_exclude(&params.exclude).map_err(map_domain_error)?;
    let now = as_of_or_now(params.as_of);
    let exclude_new_stations = params.exclude_new_stations;
    let resolution = parse_resolution(params.resolution).map_err(map_domain_error)?;
    let service = state.station_analytics_service.clone();

    // Each `blocking` closure must own its captures; `exclude` is cloned for the
    // custom branch so the two mutually-exclusive closures each get an owned
    // slice (GeoBounds and GraphResolution are `Copy`, so they need no special
    // handling).
    let exclude_custom = exclude.clone();
    let graphs = match parse_custom_range(params.from, params.to).map_err(map_domain_error)? {
        // Custom "Individual" range: the `{timeframe}` path segment is ignored.
        Some((from, to)) => blocking(move || {
            service.stations_summary_graphs_custom(
                bounds,
                &exclude_custom,
                from,
                to,
                resolution,
                now,
                exclude_new_stations,
            )
        })
        .await
        .map_err(map_domain_error)?,
        None => {
            let Some(timeframe) = GraphTimeframe::from_key(&timeframe) else {
                return Err(map_domain_error(DomainError::InvalidQuery(format!(
                    "unknown timeframe '{timeframe}'"
                ))));
            };
            blocking(move || {
                service.stations_summary_graphs_timeframe(
                    bounds,
                    &exclude,
                    timeframe,
                    resolution,
                    now,
                    exclude_new_stations,
                )
            })
            .await
            .map_err(map_domain_error)?
        }
    };
    let dto = SummaryPeriodGraphsDto::from(graphs);
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// The monthly totals card of the summary page over the included stations.
#[utoipa::path(
    get,
    path = "/api/bff/stations/summary/monthly",
    tag = "BFF API",
    params(
        BffStationSummaryQueryParams,
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Monthly totals over the included stations' whole history", body = MonthlyTotalsDto,
            headers(
                ("Cache-Control" = String, description = "public, max-age=3600, must-revalidate (as_of-pinned windowed cards)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body) for If-None-Match revalidation")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 400, description = "Invalid or missing bounds / exclude ids", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_stations_summary_monthly(
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(params): Query<BffStationSummaryQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let bounds = summary_bounds(&params).map_err(map_domain_error)?;
    let exclude = parse_exclude(&params.exclude).map_err(map_domain_error)?;
    let now = as_of_or_now(params.as_of);
    let exclude_new_stations = params.exclude_new_stations;

    let service = state.station_analytics_service.clone();
    let monthly = blocking(move || {
        service.stations_summary_monthly(bounds, &exclude, now, exclude_new_stations)
    })
    .await
    .map_err(map_domain_error)?;
    let dto = MonthlyTotalsDto::from(monthly);
    Ok(cached_json(&dto, CachePolicy::Windowed, &headers))
}

/// Streams an asset's binary content from object storage with the correct
/// headers. The BFF is the only public interface to Garage: browsers never reach
/// the storage directly. `Content-Type`/`Content-Length` come from the asset's
/// DB metadata, `ETag` from its content hash and `Cache-Control` from its origin
/// (immutable for built-in assets, short-lived for provider images).
#[utoipa::path(
    get,
    path = "/api/bff/assets/{id}/content",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Asset id"),
        ("If-None-Match" = String, Header, description = "ETag of a previously cached body; answered with 304 when it still matches")
    ),
    responses(
        (status = 200, description = "Image content (streamed from object storage)",
            headers(
                ("Content-Type" = String, description = "MIME type of the asset from DB metadata (e.g. image/svg+xml)"),
                ("Content-Length" = String, description = "Byte size of the streamed body"),
                ("ETag" = String, description = "Strong ETag (SHA-256 content hash) for If-None-Match revalidation"),
                ("Cache-Control" = String, description = "public, max-age=31536000, immutable (built-in assets) or public, max-age=3600 (provider images)")
            )
        ),
        (status = 304, description = "Not Modified: If-None-Match matches the current ETag",
            headers(
                ("ETag" = String, description = "The current strong ETag")
            )
        ),
        (status = 404, description = "Asset not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_asset_content(
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let asset_service = state.asset_service.clone();
    let asset = blocking(move || asset_service.find_by_id(AssetId(id)))
        .await
        .map_err(map_domain_error)?
        .ok_or_else(|| map_domain_error(DomainError::NotFound(id)))?;

    let etag = format!("\"{}\"", asset.sha256.0);

    // Conditional GET: when the client already has exactly this content version,
    // answer 304 Not Modified without streaming the object from storage.
    if headers
        .get(IF_NONE_MATCH)
        .is_some_and(|if_none_match| if_none_match.as_bytes() == etag.as_bytes())
    {
        let mut not_modified = Response::new(Body::empty());
        *not_modified.status_mut() = StatusCode::NOT_MODIFIED;
        not_modified
            .headers_mut()
            .insert(ETAG, HeaderValue::from_str(&etag).unwrap());
        return Ok(not_modified);
    }

    let storage = state.asset_storage.clone();
    let object_key = asset.object_key.clone();
    let stream = storage
        .get_stream(&object_key)
        .await
        .map_err(map_domain_error)?;

    let cache_control = match asset.origin {
        AssetOrigin::Builtin => "public, max-age=31536000, immutable",
        AssetOrigin::Provider => "public, max-age=3600",
    };
    let mut response = Response::new(Body::from_stream(stream.body));
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&asset.content_type.0)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    if let Ok(length) = HeaderValue::from_str(&asset.byte_size.0.to_string()) {
        response.headers_mut().insert(CONTENT_LENGTH, length);
    }
    if let Ok(etag) = HeaderValue::from_str(&etag) {
        response.headers_mut().insert(ETAG, etag);
    }
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache_control));
    Ok(response)
}

// -- Data-sources pages ------------------------------------------------------

/// Resolves a data source's logo URL from its linked asset. Empty when there is
/// no logo (the source's provider serves none), so the frontend falls back to
/// the bundled data-source SVG.
async fn data_source_image_url(
    state: &AppState,
    logo_asset_id: Option<AssetId>,
) -> Result<String, (StatusCode, Json<ErrorResponseDto>)> {
    let Some(asset_id) = logo_asset_id else {
        return Ok(String::new());
    };
    let service = state.asset_service.clone();
    let asset = blocking(move || service.find_by_id(asset_id))
        .await
        .map_err(map_domain_error)?;
    Ok(asset.map_or_else(String::new, |asset| {
        format!("/api/bff/assets/{}/content", asset.id.0)
    }))
}

/// Maps a per-source import run to its DTO. The list view only needs the status
/// (so its warning/error counters are 0); the detail passes the real counters.
fn import_run_dto(run: DataImportRun, warnings: i64, errors: i64) -> BffDataSourceImportDto {
    BffDataSourceImportDto {
        status: run.status.as_str().to_string(),
        started_at: run.started_at,
        finished_at: run.finished_at,
        duration_seconds: run.duration_seconds(),
        failure_message: run.failure_message,
        warning_count: warnings,
        error_count: errors,
        added_measurements: run.facts.added_measurements,
        added_stations: run.facts.added_stations,
    }
}

/// The data-sources overview (`GET /api/bff/data-sources`): one row per
/// configured data source with its station/channel counts and last successful
/// import.
#[utoipa::path(
    get,
    path = "/api/bff/data-sources",
    tag = "BFF API",
    responses(
        (status = 200, description = "Data-sources overview (one row per provider)", body = BffDataSourceListDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_data_sources(
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let service = state.data_source_analytics_service.clone();
    let overview = blocking(move || service.overview())
        .await
        .map_err(map_domain_error)?;

    // Every logo is resolved in one round trip instead of one lookup per row.
    let mut logo_ids: Vec<AssetId> = overview
        .iter()
        .filter_map(|row| row.logo_asset_id)
        .collect();
    logo_ids.sort_unstable_by_key(|asset_id| asset_id.0);
    logo_ids.dedup_by(|left, right| left.0 == right.0);
    let logo_urls: HashMap<Uuid, String> = if logo_ids.is_empty() {
        HashMap::new()
    } else {
        let service = state.asset_service.clone();
        blocking(move || service.find_by_ids(&logo_ids))
            .await
            .map_err(map_domain_error)?
            .into_iter()
            .map(|asset| {
                (
                    asset.id.0,
                    format!("/api/bff/assets/{}/content", asset.id.0),
                )
            })
            .collect()
    };

    let mut items = Vec::with_capacity(overview.len());
    for row in overview {
        let image_url = row
            .logo_asset_id
            .and_then(|asset_id| logo_urls.get(&asset_id.0).cloned())
            .unwrap_or_default();
        items.push(BffDataSourceListItemDto {
            id: row.id,
            name: row.name,
            provider_type: row.provider_type,
            last_updated_at: row.last_updated_at,
            station_count: row.station_count,
            channel_count: row.channel_count,
            image_url,
            last_import: row.last_import.map(|run| import_run_dto(run, 0, 0)),
        });
    }
    let dto = BffDataSourceListDto { items };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

/// The positioned counting stations of a source as map markers. Only stations
/// with coordinates can be placed on the detail map.
fn positioned_stations(stations: &[CountingStation]) -> Vec<StationMapDto> {
    stations
        .iter()
        .filter_map(|station| {
            station.coordinates.map(|coords| StationMapDto {
                id: station.id.0,
                name: station.name.0.clone(),
                latitude: coords.latitude,
                longitude: coords.longitude,
                status: StationStatusDto::from(station.status),
            })
        })
        .collect()
}

/// The data-source detail page (`GET /api/bff/data-sources/{id}`): the large
/// logo URL, the Data-Overview facts and the feature badges.
///
/// The aggregates come from the read model the import job fills, so this is a
/// primary-key read; the map stations have their own endpoint
/// (`/api/bff/data-sources/{id}/stations`) and the live run its own
/// (`/status`), so neither waits for this payload.
#[utoipa::path(
    get,
    path = "/api/bff/data-sources/{id}",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Data source UUID")
    ),
    responses(
        (status = 200, description = "Data-source detail", body = BffDataSourceDetailDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 404, description = "Data source not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_data_source_detail(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let service = state.data_source_analytics_service.clone();
    let data_source_id = data_source_vo::Id(id);
    let detail = blocking(move || service.detail(data_source_id))
        .await
        .map_err(map_domain_error)?;

    let image_url = data_source_image_url(&state, detail.data_source.logo_asset_id).await?;

    let warnings = detail.last_import_warnings;
    let errors = detail.last_import_errors;
    let last_import = detail
        .last_import
        .map(|run| import_run_dto(run, warnings, errors));

    let dto = BffDataSourceDetailDto {
        id: detail.data_source.id.0,
        name: detail.data_source.name.0,
        provider_type: detail.data_source.provider_type.0,
        image_url,
        station_count: detail.station_count,
        channel_count: detail.channel_count,
        last_updated_at: detail.data_source.last_updated_at,
        imported_until: detail.data_source.imported_until,
        first_data_at: detail.first_data_at,
        last_data_at: detail.last_data_at,
        has_historical: detail.has_historical,
        has_real_time: detail.has_real_time,
        has_full_current_year: detail.has_full_current_year,
        coverage_checked_until: detail.coverage_checked_until,
        last_import,
        aggregates_computed_at: detail.aggregates_computed_at,
    };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

/// The map slice of one data source
/// (`GET /api/bff/data-sources/{id}/stations`): the source's name (the map's
/// accessible label) and its positioned stations.
#[utoipa::path(
    get,
    path = "/api/bff/data-sources/{id}/stations",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Data source UUID")
    ),
    responses(
        (status = 200, description = "Data-source map stations", body = BffDataSourceStationsDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 404, description = "Data source not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_data_source_stations(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let service = state.data_source_analytics_service.clone();
    let data_source_id = data_source_vo::Id(id);
    let slice = blocking(move || service.stations(data_source_id))
        .await
        .map_err(map_domain_error)?;

    let dto = BffDataSourceStationsDto {
        id: slice.data_source_id,
        name: slice.name,
        stations: positioned_stations(&slice.stations),
    };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

/// The live run of one data source
/// (`GET /api/bff/data-sources/{id}/status`): the newest run plus its
/// warning/error counters. Three indexed lookups — the page polls this every
/// 5 s while an import runs instead of re-reading the aggregate payload.
#[utoipa::path(
    get,
    path = "/api/bff/data-sources/{id}/status",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Data source UUID")
    ),
    responses(
        (status = 200, description = "Data-source live run status", body = BffDataSourceStatusDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 404, description = "Data source not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_data_source_status(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let service = state.data_source_analytics_service.clone();
    let data_source_id = data_source_vo::Id(id);
    let last_import = blocking(move || service.last_import(data_source_id))
        .await
        .map_err(map_domain_error)?;

    let dto = BffDataSourceStatusDto {
        id,
        last_import: last_import
            .map(|status| import_run_dto(status.run, status.warnings, status.errors)),
    };
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

/// Default page size of the import-run history (issue #48: the last 50 jobs).
const DEFAULT_IMPORT_PAGE_LIMIT: usize = 50;
/// Upper bound so a caller cannot request an unbounded history.
const MAX_IMPORT_PAGE_LIMIT: usize = 500;

/// The per-data-source import-run history (`GET /api/bff/data-sources/{id}/imports`).
/// Runs are newest first and paginated with `offset`/`limit` (default 0/50); the
/// average duration is computed server-side over **all** finished runs, not only
/// the visible page.
#[utoipa::path(
    get,
    path = "/api/bff/data-sources/{id}/imports",
    tag = "BFF API",
    params(
        ("id" = Uuid, Path, description = "Data source UUID"),
        BffDataSourceImportsQueryParams
    ),
    responses(
        (status = 200, description = "One newest-first page of the import-run history plus total and average duration", body = BffDataSourceImportsDto,
            headers(
                ("Cache-Control" = String, description = "no-store (live response, must not be cached)"),
                ("ETag" = String, description = "Strong ETag (SHA-256 of the serialized body)")
            )
        ),
        (status = 404, description = "Data source not found", body = ErrorResponseDto),
        (status = 500, description = "Internal Server Error", body = ErrorResponseDto)
    )
)]
pub async fn get_bff_data_source_imports(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Query(params): Query<BffDataSourceImportsQueryParams>,
) -> Result<Response, (StatusCode, Json<ErrorResponseDto>)> {
    let offset = params.offset.unwrap_or(0);
    let limit = params
        .limit
        .unwrap_or(DEFAULT_IMPORT_PAGE_LIMIT)
        .clamp(1, MAX_IMPORT_PAGE_LIMIT);

    let service = state.data_source_analytics_service.clone();
    let data_source_id = data_source_vo::Id(id);
    let page = blocking(move || service.imports_page(data_source_id, offset, limit))
        .await
        .map_err(map_domain_error)?;

    let mut items = Vec::with_capacity(page.items.len());
    for run in page.items {
        let warnings = run.facts.warning_count;
        let errors = run.facts.error_count;
        items.push(import_run_dto(run, warnings, errors));
    }

    let dto = BffDataSourceImportsDto::new(
        id,
        items,
        page.total,
        offset,
        limit,
        page.average_duration_seconds,
    );
    Ok(cached_json(&dto, CachePolicy::NoStore, &headers))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::core::domain::assets::asset::value_objects::{
        ByteSize, ContentType, ObjectKey, Sha256,
    };
    use crate::core::domain::assets::asset::{Asset, AssetOrigin, BuiltinImage};
    use crate::core::domain::assets::service_port::AssetServicePort;
    use crate::core::domain::counting_stations::counting_station::value_objects as station_vo;

    /// Asset service double that counts the lookups, so the batching contract of
    /// `station_image_urls` is observable.
    struct CountingAssetService {
        default: Asset,
        linked: Vec<Asset>,
        find_by_ids_calls: AtomicUsize,
        find_by_id_calls: AtomicUsize,
    }

    fn asset(id: u128) -> Asset {
        let now = Utc::now();
        Asset {
            id: AssetId(Uuid::from_u128(id)),
            object_key: ObjectKey(format!("builtin/{id}.svg")),
            content_type: ContentType("image/svg+xml".to_string()),
            byte_size: ByteSize(1),
            sha256: Sha256("00".to_string()),
            origin: AssetOrigin::Builtin,
            created_at: now,
            updated_at: now,
        }
    }

    fn station(id: u128, image_asset: Option<u128>) -> CountingStation {
        CountingStation {
            id: station_vo::Id(Uuid::from_u128(id)),
            name: station_vo::Name(format!("station {id}")),
            description: station_vo::Description(String::new()),
            external_datasource_id: None,
            data_source_id: None,
            coordinates: None,
            timezone: station_vo::Timezone("Europe/Berlin".to_string()),
            image_asset_id: image_asset.map(|id| AssetId(Uuid::from_u128(id))),
            image_sha256: None,
            status: station_vo::Status::Active,
        }
    }

    impl AssetServicePort for CountingAssetService {
        fn sync_builtin_images(&self, _builtin: &[BuiltinImage]) -> Result<(), DomainError> {
            Ok(())
        }

        fn default_asset(&self) -> Result<Asset, DomainError> {
            Ok(self.default.clone())
        }

        fn store_provider_image(
            &self,
            _sha256: Sha256,
            _content_type: ContentType,
            _bytes: &[u8],
        ) -> Result<Asset, DomainError> {
            Err(DomainError::Database("not used in this test".to_string()))
        }

        fn find_by_id(&self, id: AssetId) -> Result<Option<Asset>, DomainError> {
            self.find_by_id_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.linked.iter().find(|asset| asset.id == id).cloned())
        }

        fn find_by_ids(&self, ids: &[AssetId]) -> Result<Vec<Asset>, DomainError> {
            self.find_by_ids_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .linked
                .iter()
                .filter(|asset| ids.contains(&asset.id))
                .cloned()
                .collect())
        }
    }

    #[tokio::test]
    async fn station_image_urls_resolves_every_linked_asset_in_one_call() {
        let service = Arc::new(CountingAssetService {
            default: asset(0xbeef),
            linked: vec![asset(0x1), asset(0x2), asset(0x3)],
            find_by_ids_calls: AtomicUsize::new(0),
            find_by_id_calls: AtomicUsize::new(0),
        });
        let stations = vec![
            station(0x11, Some(0x1)),
            station(0x12, Some(0x2)),
            station(0x13, None),
            station(0x14, Some(0x3)),
            // Duplicate link: must not trigger a second lookup.
            station(0x15, Some(0x1)),
        ];

        let urls = station_image_urls(service.clone(), &stations)
            .await
            .unwrap();

        assert_eq!(
            service.find_by_ids_calls.load(Ordering::SeqCst),
            1,
            "one batch lookup for every station, independent of the station count"
        );
        assert_eq!(
            service.find_by_id_calls.load(Ordering::SeqCst),
            0,
            "the per-id lookup must no longer be used on the batch path"
        );
        assert_eq!(
            urls[&Uuid::from_u128(0x11)],
            format!("/api/bff/assets/{}/content", Uuid::from_u128(0x1))
        );
        assert_eq!(
            urls[&Uuid::from_u128(0x13)],
            format!("/api/bff/assets/{}/content", Uuid::from_u128(0xbeef)),
            "a station without a linked asset falls back to the default"
        );
    }

    #[tokio::test]
    async fn station_image_urls_falls_back_to_the_default_for_stale_links() {
        let service = Arc::new(CountingAssetService {
            default: asset(0xbeef),
            linked: vec![],
            find_by_ids_calls: AtomicUsize::new(0),
            find_by_id_calls: AtomicUsize::new(0),
        });
        let stations = vec![station(0x21, Some(0x99))];

        let urls = station_image_urls(service.clone(), &stations)
            .await
            .unwrap();

        assert_eq!(service.find_by_ids_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            urls[&Uuid::from_u128(0x21)],
            format!("/api/bff/assets/{}/content", Uuid::from_u128(0xbeef))
        );
    }

    #[tokio::test]
    async fn station_image_urls_skips_the_batch_lookup_without_linked_assets() {
        let service = Arc::new(CountingAssetService {
            default: asset(0xbeef),
            linked: vec![],
            find_by_ids_calls: AtomicUsize::new(0),
            find_by_id_calls: AtomicUsize::new(0),
        });
        let stations = vec![station(0x31, None), station(0x32, None)];

        let urls = station_image_urls(service.clone(), &stations)
            .await
            .unwrap();

        assert_eq!(service.find_by_ids_calls.load(Ordering::SeqCst), 0);
        assert_eq!(urls.len(), 2);
    }
}
