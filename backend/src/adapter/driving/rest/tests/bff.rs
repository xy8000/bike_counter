//! Tests for the Backend-for-Frontend (BFF) endpoints.
//!
//! The BFF API is consumed by the React frontend only and is documented in the
//! same OpenAPI document under its own `BFF API` tag. The endpoints are split by
//! frontend widget: `/api/bff/stations` (map markers), `/api/bff/stations/sidebar`
//! (sidebar list + visible/global counter), `/api/bff/stations/search` (search
//! dialog: all stations + actions) and `/api/bff/global-summary` (header).

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::Utc;
use uuid::Uuid;

use crate::adapter::driving::rest::tests::TestApp;
use crate::adapter::driving::rest::tests::fixtures;
use crate::adapter::driving::rest::tests::mocks::{
    MockChannelRepository, MockCountingStationRepository, MockDataSourceRepository,
    MockMeasurementRepository, unavailable_database_storage_service,
};
use crate::core::application::counting_station_service::CountingStationService;
use crate::core::application::station_analytics::StationAnalyticsService;
use crate::core::domain::channels::channel::Channel;
use crate::core::domain::channels::channel::value_objects as channel_vo;
use crate::core::domain::counting_stations::counting_station::CountingStation;
use crate::core::domain::counting_stations::counting_station::value_objects as station_vo;
use crate::core::domain::measurements::measurement::Measurement;
use crate::core::domain::measurements::measurement::value_objects as measurement_vo;

/// A bounding box around Münster that contains station A (51.9565, 7.6152).
const STATIONS_BBOX: &str = "?min_lat=51.9&min_lng=7.5&max_lat=52.0&max_lng=7.8";

/// The sample analytics service with the given per-channel native widths, as
/// the rollup-maintained bounds aggregate would report them.
fn analytics_with_resolutions(resolutions: &[(Uuid, i64)]) -> Arc<StationAnalyticsService> {
    Arc::new(StationAnalyticsService::new(
        Arc::new(fixtures::sample_counting_station_repository()),
        Arc::new(fixtures::sample_channel_repository()),
        Arc::new(MockMeasurementRepository {
            measurements: vec![fixtures::measurement_a(), fixtures::measurement_b()],
            channel_resolutions: resolutions.iter().copied().collect(),
        }),
        Arc::new(fixtures::sample_job_repository()),
        Arc::new(MockDataSourceRepository::default()),
    ))
}

// ---------------------------------------------------------------------------
// Map markers: GET /api/bff/stations
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_map_returns_only_positioned_stations_inside_the_bounds() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!("/api/bff/stations{STATIONS_BBOX}"))
        .await;

    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items should be an array");
    assert_eq!(
        items.len(),
        1,
        "station B has no coordinates and is filtered out"
    );

    let item = &items[0];
    assert_eq!(item["id"], fixtures::STATION_ID_A.to_string());
    assert_eq!(item["name"], "Station A");
    assert_eq!(item["latitude"], 51.9565);
    assert_eq!(item["longitude"], 7.6152);
    assert_eq!(item["status"], "active");
    // The map DTO is minimal: no summary-only fields.
    assert!(item.get("description").is_none());
    assert!(item.get("channel_count").is_none());
    assert!(item.get("bikes_last_day").is_none());
}

#[tokio::test]
async fn bff_map_requires_bounds() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/stations").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("all four bounds"),
        "missing bounds should be rejected"
    );
}

#[tokio::test]
async fn bff_map_rejects_partial_bounds() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/stations?min_lat=51.9").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("all four bounds")
    );
}

#[tokio::test]
async fn bff_map_rejects_inverted_bounds() {
    let app = TestApp::new();
    let (status, _) = app
        .get_json("/api/bff/stations?min_lat=52.0&min_lng=7.5&max_lat=51.9&max_lng=7.8")
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn bff_map_reports_inactive_status_for_retired_stations() {
    // A station the provider no longer serves is persisted as `inactive`; the
    // map marker must report it so the frontend renders the inactive flag.
    let service = Arc::new(CountingStationService::new(Arc::new(
        MockCountingStationRepository::new(vec![fixtures::station_inactive()]),
    )));
    let app = TestApp::with_counting_station_service(service);
    let (status, body) = app
        .get_json(&format!("/api/bff/stations{STATIONS_BBOX}"))
        .await;

    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items should be an array");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], fixtures::STATION_ID_C.to_string());
    assert_eq!(items[0]["status"], "inactive");
}

// ---------------------------------------------------------------------------
// Sidebar: GET /api/bff/stations/sidebar
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_sidebar_returns_shell_and_visible_total_counters() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!("/api/bff/stations/sidebar{STATIONS_BBOX}"))
        .await;

    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items should be an array");
    assert_eq!(
        items.len(),
        1,
        "only station A lies inside the bounds (station B has no coordinates)"
    );

    let item = &items[0];
    assert_eq!(item["name"], "Station A");
    assert_eq!(item["latitude"], 51.9565);
    // The shell carries the identity + image only; the stats live in the stats
    // sub-resource so the identity renders immediately.
    assert!(
        item["image_url"]
            .as_str()
            .is_some_and(|url| !url.is_empty()),
        "the shell resolves an image URL per station"
    );
    assert!(item.get("channel_count").is_none());
    assert!(item.get("bikes_last_day").is_none());

    assert_eq!(body["visible_count"], 1);
    assert_eq!(body["total_count"], 2, "there are two stations in total");
    assert!(
        body["_links"]["stats"]["href"]
            .as_str()
            .unwrap_or_default()
            .contains("/api/bff/stations/sidebar/stats"),
        "the shell advertises the stats sub-resource link"
    );
}

#[tokio::test]
async fn bff_sidebar_requires_bounds() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/stations/sidebar").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("all four bounds")
    );
}

#[tokio::test]
async fn bff_sidebar_stats_counts_bikes_on_the_last_day() {
    let station = CountingStation {
        id: station_vo::Id(fixtures::STATION_ID_A),
        name: station_vo::Name("Station A".to_string()),
        description: station_vo::Description("First station".to_string()),
        external_datasource_id: None,
        data_source_id: Some(station_vo::DataSourceId(fixtures::DATA_SOURCE_ID_A)),
        coordinates: Some(station_vo::GeoCoordinates {
            latitude: 51.9565,
            longitude: 7.6152,
        }),
        // UTC keeps the window deterministic: "yesterday" is the previous UTC day.
        timezone: station_vo::Timezone("UTC".to_string()),
        image_asset_id: None,
        image_sha256: None,
        status: station_vo::Status::Active,
    };
    let channel = Channel {
        id: channel_vo::Id(fixtures::CHANNEL_ID_A),
        counting_station_id: channel_vo::CountingStationId(fixtures::STATION_ID_A),
        name: channel_vo::Name("Channel A1".to_string()),
        description: channel_vo::Description("Northbound lane".to_string()),
        external_datasource_id: None,
    };
    // Yesterday, 12:00 UTC — always inside the previous complete UTC day.
    let yesterday_noon = {
        let now = Utc::now();
        let yesterday = now.date_naive().pred_opt().expect("valid date");
        yesterday
            .and_hms_opt(12, 0, 0)
            .expect("valid time")
            .and_utc()
    };
    let measurement = Measurement {
        id: measurement_vo::Id(Uuid::new_v4()),
        value: measurement_vo::Value(17),
        channel_id: measurement_vo::ChannelId(fixtures::CHANNEL_ID_A),
        timestamp: measurement_vo::Timestamp(yesterday_noon),
        resolution_seconds: measurement_vo::ResolutionSeconds(3600),
        interval_end: None,
    };
    let service = Arc::new(StationAnalyticsService::new(
        Arc::new(MockCountingStationRepository::new(vec![station])),
        Arc::new(MockChannelRepository {
            channels: vec![channel],
        }),
        Arc::new(MockMeasurementRepository {
            measurements: vec![measurement],
            channel_resolutions: Default::default(),
        }),
        Arc::new(crate::adapter::driving::rest::tests::fixtures::sample_job_repository()),
        Arc::new(MockDataSourceRepository::default()),
    ));
    let app = TestApp::with_station_analytics_service(service);

    let (status, body) = app
        .get_json(&format!("/api/bff/stations/sidebar/stats{STATIONS_BBOX}"))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["items"][0]["station_id"],
        fixtures::STATION_ID_A.to_string()
    );
    assert_eq!(body["items"][0]["channel_count"], 1);
    assert_eq!(body["items"][0]["bikes_last_day"], 17);
}

// ---------------------------------------------------------------------------
// Search: GET /api/bff/stations/search
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_search_returns_all_stations_and_the_action_map() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/stations/search").await;

    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items should be an array");
    assert_eq!(
        items.len(),
        2,
        "all stations are returned, no bounds needed"
    );

    assert_eq!(
        body["actions"]["find_on_map"]["enabled"], true,
        "the find-on-map action is enabled all the time for now"
    );
    assert_eq!(
        body["actions"]["open_detail"]["enabled"], true,
        "the open-detail action is enabled all the time for now"
    );
    for item in items {
        assert!(
            item["image_url"]
                .as_str()
                .is_some_and(|url| !url.is_empty()),
            "every search result resolves an image URL (linked asset or the built-in default)"
        );
    }
}

// ---------------------------------------------------------------------------
// Global summary: GET /api/bff/global-summary
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_global_summary_returns_whole_system_stats() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/global-summary").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["station_count"], 2);
    assert_eq!(body["channel_count"], 2);
    // The sample measurements are not on the previous local day, so the total is
    // zero.
    assert_eq!(body["bikes_last_day_total"], 0);
    // The sample finished job has finished_at == fixtures::timestamp().
    assert_eq!(
        body["last_update"], "2024-01-01T12:00:00Z",
        "the most recent finished data-source update timestamp is exposed"
    );
}

#[tokio::test]
async fn bff_global_summary_accepts_exclude_new_stations() {
    let app = TestApp::new();
    // The Bike-Trends flag is accepted and the header total is still returned.
    let (status, body) = app
        .get_json("/api/bff/global-summary?exclude_new_stations=true")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["bikes_last_day_total"].is_i64() || body["bikes_last_day_total"].is_u64());
}

#[tokio::test]
async fn bff_version_returns_cargo_pkg_version() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/version").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["version"],
        env!("CARGO_PKG_VERSION"),
        "the endpoint should expose the crate version from Cargo.toml"
    );
}

// ---------------------------------------------------------------------------
// Frontend cache: Cache-Control + ETag revalidation (304)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_global_summary_is_cached_short_lived_with_etag_and_answers_304() {
    let app = TestApp::new();
    let uri = "/api/bff/global-summary";

    let response = app.send(axum::http::Method::GET, uri).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("cache-control").unwrap(),
        "public, max-age=60, stale-while-revalidate=300",
        "the header summary is short-lived"
    );
    let etag = response
        .headers()
        .get("etag")
        .expect("the header summary should carry a strong ETag")
        .to_str()
        .unwrap()
        .to_string();

    // Revalidation: the same ETag in If-None-Match yields 304 with no body.
    let not_modified = app
        .send_with_header(axum::http::Method::GET, uri, "if-none-match", &etag)
        .await;
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        not_modified.headers().get("etag").unwrap(),
        etag.as_str(),
        "the 304 repeats the current ETag"
    );
}

#[tokio::test]
async fn bff_windowed_summary_card_is_cached_with_etag_and_answers_304() {
    let app = TestApp::new();
    let uri = format!("/api/bff/stations/summary/overview{STATIONS_BBOX}");

    let response = app.send(axum::http::Method::GET, &uri).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("cache-control").unwrap(),
        "public, max-age=3600, must-revalidate",
        "the as_of-pinned summary overview is cached for an hour"
    );
    let etag = response
        .headers()
        .get("etag")
        .expect("the windowed card should carry a strong ETag")
        .to_str()
        .unwrap()
        .to_string();

    let not_modified = app
        .send_with_header(axum::http::Method::GET, &uri, "if-none-match", &etag)
        .await;
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        not_modified.headers().get("etag").unwrap(),
        etag.as_str(),
        "the 304 repeats the current ETag"
    );
}

#[tokio::test]
async fn bff_live_endpoints_are_not_stored() {
    let app = TestApp::new();
    for uri in [
        format!("/api/bff/stations{STATIONS_BBOX}"),
        "/api/bff/stations/search".to_string(),
        "/api/bff/data-sources".to_string(),
    ] {
        let response = app.send(axum::http::Method::GET, &uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri} should return 200");
        assert_eq!(
            response.headers().get("cache-control").unwrap(),
            "no-store",
            "{uri} is live and must not be cached"
        );
    }
}

// ---------------------------------------------------------------------------
// Database storage: GET /api/bff/storage
// ---------------------------------------------------------------------------

/// The sample footprint's totals (see `fixtures::sample_database_footprint`):
/// ten user tables, three of them `< 1 MB` so the eight-row cut is exercised.
const SAMPLE_DATABASE_BYTES: u64 = 3_600_000_000;
const SAMPLE_TABLE_BYTES: u64 = 3_408_550_000;
const SAMPLE_MEASUREMENT_BYTES: u64 = 3_400_000_000;
const SAMPLE_OTHER_TABLES_BYTES: u64 = 1_830_000;

#[tokio::test]
async fn bff_storage_reports_raw_bytes_and_the_biggest_tables() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/storage").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["database_size_bytes"], SAMPLE_DATABASE_BYTES);
    assert_eq!(
        body["table_size_bytes"], SAMPLE_TABLE_BYTES,
        "the table total covers every user table"
    );
    assert_eq!(body["table_count"], 10);
    assert_eq!(
        body["other_tables_bytes"], SAMPLE_OTHER_TABLES_BYTES,
        "the two smallest tables collapse into one sum"
    );

    let tables = body["tables"]
        .as_array()
        .expect("tables should be an array");
    assert_eq!(tables.len(), 8, "only the biggest tables are listed");

    let measurements = &tables[0];
    assert_eq!(measurements["name"], "measurements");
    assert_eq!(measurements["total_bytes"], SAMPLE_MEASUREMENT_BYTES);
    assert_eq!(measurements["heap_bytes"], 2_100_000_000u64);
    assert_eq!(measurements["index_bytes"], 1_300_000_000u64);
    assert_eq!(measurements["row_estimate"], 42_000_000);
    assert_eq!(measurements["dead_tuples"], 0);
    assert_eq!(measurements["last_autovacuum"], "2024-01-01T12:00:00Z");

    let sizes: Vec<u64> = tables
        .iter()
        .map(|table| table["total_bytes"].as_u64().unwrap())
        .collect();
    assert!(
        sizes.windows(2).all(|pair| pair[0] >= pair[1]),
        "tables are ordered biggest first: {sizes:?}"
    );

    // The numbers are bytes, never a preformatted size string.
    for table in tables {
        assert!(
            table["total_bytes"].is_u64(),
            "total_bytes is a raw integer"
        );
        assert!(
            table.get("total_size").is_none(),
            "the API must not ship a formatted size"
        );
    }
}

#[tokio::test]
async fn bff_storage_is_cached_but_can_be_revalidated() {
    let app = TestApp::new();
    let response = app.send(axum::http::Method::GET, "/api/bff/storage").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("cache-control").unwrap(),
        "public, max-age=60, stale-while-revalidate=300",
        "catalog sizes move slowly"
    );
    let etag = response
        .headers()
        .get("etag")
        .expect("the storage payload should carry a strong ETag")
        .to_str()
        .unwrap()
        .to_string();

    let not_modified = app
        .send_with_header(
            axum::http::Method::GET,
            "/api/bff/storage",
            "if-none-match",
            &etag,
        )
        .await;
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn bff_storage_reports_unavailable_when_the_catalogs_cannot_be_read() {
    // A deployment whose database role lacks the catalog privileges is a
    // capability gap, not an internal failure: the dialog renders "Unavailable".
    let app = TestApp::with_database_storage_service(unavailable_database_storage_service());
    let (status, body) = app.get_json("/api/bff/storage").await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "This information is unavailable");
}

// ---------------------------------------------------------------------------
// OpenAPI
// ---------------------------------------------------------------------------

/// Whether an OpenAPI schema documents `field`, either at the top level or
/// inside a flattened composition (`#[serde(flatten)]` renders as `allOf`).
fn schema_documents(schema: &serde_json::Value, field: &str) -> bool {
    let in_properties = |node: &serde_json::Value| {
        node["properties"]
            .as_object()
            .is_some_and(|properties| properties.contains_key(field))
    };
    in_properties(schema)
        || schema["allOf"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(in_properties))
}

#[tokio::test]
async fn openapi_contains_bff_paths_schemas_and_tag() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api-docs/openapi.json").await;

    assert_eq!(status, StatusCode::OK);

    let paths = body["paths"]
        .as_object()
        .expect("paths should be an object");
    for path in [
        "/api/bff/stations",
        "/api/bff/stations/sidebar",
        "/api/bff/stations/sidebar/stats",
        "/api/bff/stations/search",
        "/api/bff/stations/summary",
        "/api/bff/global-summary",
        "/api/bff/version",
        "/api/bff/storage",
        "/api/bff/data-sources",
        "/api/bff/data-sources/{id}",
        "/api/bff/data-sources/{id}/stations",
        "/api/bff/data-sources/{id}/status",
        "/api/bff/data-sources/{id}/imports",
        "/api/bff/station-detail/{id}",
        "/api/bff/station-detail/{id}/overview",
        "/api/bff/station-detail/{id}/graphs/{timeframe}",
        "/api/bff/station-detail/{id}/monthly",
        "/api/bff/stations/summary/overview",
        "/api/bff/stations/summary/graphs/{timeframe}",
        "/api/bff/stations/summary/monthly",
    ] {
        assert!(
            paths.contains_key(path),
            "OpenAPI document should contain {path}"
        );
    }

    let schemas = body["components"]["schemas"]
        .as_object()
        .expect("schemas should be an object");
    for schema in [
        "StationMapDto",
        "StationMapListDto",
        "StationSummaryDto",
        "SidebarStationDto",
        "SidebarShellDto",
        "SidebarStationStatsDto",
        "SidebarStatsDto",
        "StationSearchDto",
        "ActionDto",
        "GlobalSummaryDto",
        "VersionDto",
        "DatabaseStorageDto",
        "TableStorageDto",
        "StationsSummaryPageDto",
        "SummaryStationDto",
        "StationsSummaryOverviewDto",
        "StationDetailPageDto",
        "StationOverviewStatsDto",
        "PeriodGraphsDto",
        "SummaryPeriodGraphsDto",
        "PerStationSeriesDto",
        "MonthlyTotalsDto",
        "BffDataSourceListDto",
        "BffDataSourceListItemDto",
        "BffDataSourceDetailDto",
        "BffDataSourceImportDto",
        "BffDataSourceImportsDto",
        "BffDataSourceImportsQueryParams",
        "BffDataSourceStationsDto",
        "BffDataSourceStatusDto",
    ] {
        assert!(
            schemas.contains_key(schema),
            "OpenAPI document should contain schema {schema}"
        );
    }

    // `has_full_current_year` is tri-state: an expired answer is `null`, so the
    // schema must document the null instead of advertising a boolean that
    // generated clients would read as a verified negative.
    let coverage = &schemas["BffDataSourceDetailDto"]["properties"]["has_full_current_year"];
    assert!(
        coverage["nullable"].as_bool().unwrap_or(false)
            || coverage["type"]
                .as_array()
                .is_some_and(|types| types.iter().any(|value| value.as_str() == Some("null")))
            || coverage["anyOf"].as_array().is_some_and(|types| types
                .iter()
                .any(|value| value["type"].as_str() == Some("null"))),
        "has_full_current_year must be nullable (tri-state), got {coverage}"
    );
    assert!(
        schema_documents(&schemas["BffDataSourceDetailDto"], "coverage_checked_until"),
        "BffDataSourceDetailDto should document when the coverage answer expires"
    );

    // The resolution affordance is part of the contract: the graphs payload
    // documents what it actually bucketed by, and the detail shell its native
    // width, so generated clients see both fields.
    assert!(
        schemas["PeriodGraphsDto"]["properties"]
            .as_object()
            .is_some_and(|properties| properties.contains_key("resolution")),
        "PeriodGraphsDto should document its effective resolution"
    );
    assert!(
        schema_documents(&schemas["StationDetailPageDto"], "resolution_seconds"),
        "StationDetailPageDto should document the native resolution"
    );
    assert!(
        schema_documents(&schemas["StationsSummaryPageDto"], "resolution_seconds"),
        "StationsSummaryPageDto should document the coarsest native resolution"
    );
    // The capability payload names which resolutions each period supports, so a
    // generated client does not re-encode the period table.
    for schema in ["StationDetailPageDto", "StationsSummaryPageDto"] {
        assert!(
            schema_documents(&schemas[schema], "resolutions"),
            "{schema} should document the per-period resolution capabilities"
        );
    }
    assert!(
        schemas.get("ResolutionSlotDto").is_some(),
        "the capability slot DTO must be part of the OpenAPI schema"
    );

    // The storage payload documents the raw byte fields (the frontend formats
    // them) plus the per-table context rows the dialog renders.
    for (schema, fields) in [
        (
            "DatabaseStorageDto",
            &[
                "database_size_bytes",
                "table_size_bytes",
                "table_count",
                "tables",
                "other_tables_bytes",
            ][..],
        ),
        (
            "TableStorageDto",
            &[
                "name",
                "total_bytes",
                "heap_bytes",
                "index_bytes",
                "row_estimate",
                "dead_tuples",
                "last_autovacuum",
            ][..],
        ),
    ] {
        for field in fields {
            assert!(
                schemas[schema]["properties"]
                    .as_object()
                    .is_some_and(|properties| properties.contains_key(*field)),
                "{schema} should document {field}"
            );
        }
    }

    // The paginated import history documents its offset/limit query parameters
    // and the page metadata in the response schema.
    let imports_parameters =
        body["paths"]["/api/bff/data-sources/{id}/imports"]["get"]["parameters"]
            .as_array()
            .expect("the imports path should document its parameters");
    for name in ["offset", "limit"] {
        assert!(
            imports_parameters
                .iter()
                .any(|parameter| parameter["name"] == name && parameter["in"] == "query"),
            "the imports path should document the {name} query parameter"
        );
    }
    for field in [
        "items",
        "total",
        "offset",
        "limit",
        "average_duration_seconds",
        "_links",
    ] {
        assert!(
            schemas["BffDataSourceImportsDto"]["properties"]
                .get(field)
                .is_some(),
            "BffDataSourceImportsDto should expose the {field} field"
        );
    }

    let tags = body["tags"].as_array().expect("tags should be an array");
    assert!(
        tags.iter().any(|tag| tag["name"] == "BFF API"),
        "OpenAPI document should contain a 'BFF API' tag"
    );
    // The overview + asset endpoints are registered too.
    for path in [
        "/api/bff/station-overview/{id}",
        "/api/bff/station-overview/{id}/stats",
        "/api/bff/assets/{id}/content",
    ] {
        assert!(
            paths.contains_key(path),
            "OpenAPI document should contain {path}"
        );
    }
    for schema in ["StationOverviewDto", "MetricDto", "Trend"] {
        assert!(
            schemas.contains_key(schema),
            "OpenAPI document should contain schema {schema}"
        );
    }
}

#[tokio::test]
async fn openapi_documents_title_examples_and_cache_headers() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api-docs/openapi.json").await;

    assert_eq!(status, StatusCode::OK);

    // The document no longer calls itself a REST API.
    assert_eq!(body["info"]["title"], "Bike Counter API");
    let description = body["info"]["description"].as_str().unwrap_or_default();
    assert!(
        !description.contains("RESTful API"),
        "info.description should not advertise a RESTful API"
    );

    // Field-level examples are emitted into the component schemas.
    assert_eq!(
        body["components"]["schemas"]["GlobalSummaryDto"]["properties"]["station_count"]["example"],
        12
    );

    // The cacheable global-summary endpoint documents its Cache-Control + ETag
    // response headers, the conditional If-None-Match request header and the 304
    // revalidation response.
    let get = &body["paths"]["/api/bff/global-summary"]["get"];
    let headers = &get["responses"]["200"]["headers"];
    assert!(
        headers.get("Cache-Control").is_some(),
        "global-summary 200 response should document Cache-Control"
    );
    assert!(
        headers.get("ETag").is_some(),
        "global-summary 200 response should document ETag"
    );
    assert!(
        get["responses"].get("304").is_some(),
        "cacheable endpoint should document a 304 response"
    );
    let parameters = get["parameters"]
        .as_array()
        .expect("parameters should be an array");
    assert!(
        parameters
            .iter()
            .any(|p| p["name"] == "If-None-Match" && p["in"] == "header"),
        "cacheable endpoint should document the If-None-Match request header"
    );

    // A no-store endpoint documents Cache-Control: no-store too.
    let stations_headers =
        &body["paths"]["/api/bff/stations"]["get"]["responses"]["200"]["headers"];
    assert!(
        stations_headers.get("Cache-Control").is_some(),
        "stations 200 response should document Cache-Control"
    );
}

// ---------------------------------------------------------------------------
// Station overview page: GET /api/bff/station-overview/{id}
// ---------------------------------------------------------------------------

/// The mock asset id returned by `sample_asset_service()` (the default image).
const MOCK_ASSET_ID: u128 = 0xAAA;

#[tokio::test]
async fn bff_station_overview_returns_the_shell_with_a_stats_link() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-overview/{}",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], fixtures::STATION_ID_A.to_string());
    assert_eq!(body["name"], "Station A");
    assert_eq!(body["description"], "First station");
    assert_eq!(body["channel_count"], 2);

    // The image URL resolves to the built-in default asset (station A has no
    // linked provider image).
    assert_eq!(
        body["image_url"],
        format!("/api/bff/assets/{}/content", Uuid::from_u128(MOCK_ASSET_ID))
    );
    assert_eq!(
        body["detail_url"],
        format!("/stations/{}", fixtures::STATION_ID_A)
    );

    // The shell advertises the stats sub-resource and carries no aggregation
    // (the name renders as soon as the identity arrives).
    assert!(
        body["_links"]["stats"]["href"]
            .as_str()
            .unwrap_or_default()
            .contains(&format!(
                "/api/bff/station-overview/{}/stats",
                fixtures::STATION_ID_A
            )),
        "the shell advertises the stats sub-resource link"
    );
    assert!(body.get("total_bikes").is_none());
    assert!(body.get("metrics").is_none());
}

#[tokio::test]
async fn bff_station_overview_stats_returns_total_bikes_and_four_metrics() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-overview/{}/stats",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    // All-time total: both sample measurements (42 + 1337) on station A's two
    // channels, so they are counted regardless of the windows.
    assert_eq!(body["total_bikes"], 1379);

    // Exactly the four metrics (day, 7 days, month, year), each with a trend.
    let metrics = body["metrics"]
        .as_array()
        .expect("metrics should be an array");
    assert_eq!(metrics.len(), 4);
    let keys: Vec<&str> = metrics
        .iter()
        .map(|metric| metric["key"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        keys,
        vec!["last_day", "last_7_days", "last_month", "last_year"]
    );
    for metric in metrics {
        assert!(metric["current"].is_i64() || metric["current"].is_u64());
        assert!(metric["previous"].is_i64() || metric["previous"].is_u64());
        assert!(
            ["up", "down", "flat"].contains(&metric["trend"].as_str().unwrap_or_default()),
            "unexpected trend: {}",
            metric["trend"]
        );
    }
}

#[tokio::test]
async fn bff_station_overview_unknown_station_returns_404() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!("/api/bff/station-overview/{}", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().is_some());
}

#[tokio::test]
async fn bff_station_overview_stats_unknown_station_returns_404() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-overview/{}/stats",
            Uuid::new_v4()
        ))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().is_some());
}

// ---------------------------------------------------------------------------
// Station detail page (shell + per-card sub-resources)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_station_detail_returns_shell_with_links_and_channels() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], fixtures::STATION_ID_A.to_string());
    assert_eq!(body["name"], "Station A");
    assert_eq!(body["description"], "First station");
    assert_eq!(body["channel_count"], 2);
    assert_eq!(body["last_update"], "2024-01-01T12:00:00Z");
    let channels = body["channels"]
        .as_array()
        .expect("channels should be an array");
    assert_eq!(channels.len(), 2);
    // The shell carries HATEOAS links and no aggregated stats.
    for rel in [
        "self",
        "overview",
        "graphs_day",
        "graphs_week",
        "graphs_last_30_days",
        "graphs_year",
        "monthly",
    ] {
        assert!(
            body["_links"][rel]["href"].is_string(),
            "shell should carry a '{rel}' link"
        );
    }
    assert!(body.get("metrics").is_none());
    assert!(body.get("graphs").is_none());
    // The windowed links embed an as_of reference so they are cacheable.
    let overview_href = body["_links"]["overview"]["href"]
        .as_str()
        .unwrap_or_default();
    assert!(
        overview_href.contains("as_of="),
        "overview link should pin as_of, got: {overview_href}"
    );
    // The monthly card is whole-history, but it still pins as_of so the response
    // is a pure function of its URL like the other windowed cards.
    let monthly_href = body["_links"]["monthly"]["href"]
        .as_str()
        .unwrap_or_default();
    assert!(
        monthly_href.contains("as_of="),
        "monthly link should pin as_of, got: {monthly_href}"
    );
}

#[tokio::test]
async fn bff_station_detail_unknown_station_returns_404() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!("/api/bff/station-detail/{}", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().is_some());
}

#[tokio::test]
async fn bff_station_detail_overview_returns_total_and_metrics() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/overview?as_of=2024-01-11T12:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total_bikes"], 1379);
    let metrics = body["metrics"]
        .as_array()
        .expect("metrics should be an array");
    assert_eq!(metrics.len(), 4);
    let keys: Vec<&str> = metrics
        .iter()
        .map(|metric| metric["key"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        keys,
        vec!["last_day", "last_7_days", "last_month", "last_year"]
    );
}

#[tokio::test]
async fn bff_station_detail_overview_exclude_new_stations_reports_is_new() {
    let app = TestApp::new();
    // The fixture measurement is at 2024-01-01T12:00Z; with `as_of` one day
    // later the station's earliest measurement falls inside every metric's
    // comparison window, so it is "new" under the Bike-Trends setting.
    let url = |exclude_new_stations: bool| {
        format!(
            "/api/bff/station-detail/{}/overview?as_of=2024-01-02T12:00:00Z&exclude_new_stations={}",
            fixtures::STATION_ID_A,
            exclude_new_stations
        )
    };

    // Without the setting the trend is reported normally (is_new = false).
    let (status, plain) = app.get_json(&url(false)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        plain["metrics"]
            .as_array()
            .expect("metrics should be an array")
            .iter()
            .all(|metric| metric["is_new"] == false)
    );

    // With the setting on and the station introduced inside the comparison
    // windows, it is reported as "new" for every metric.
    let (status, filtered) = app.get_json(&url(true)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        filtered["metrics"]
            .as_array()
            .expect("metrics should be an array")
            .iter()
            .all(|metric| metric["is_new"] == true)
    );
}

#[tokio::test]
async fn bff_station_detail_graphs_returns_one_timeframe() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/week?as_of=2024-01-11T12:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    for field in [
        "current",
        "previous",
        "weekday_radar",
        "weekday_radar_previous",
        "hourly",
        "hourly_previous",
        "channel_pie",
        "per_channel",
    ] {
        assert!(
            body[field].is_array(),
            "graphs/week should contain '{field}'"
        );
    }
}

#[tokio::test]
async fn bff_station_detail_page_reports_the_coarsest_native_resolution() {
    // Channels A1 (hourly) and A2 (daily): the station label uses the coarsest
    // width, so the chart can never claim a finer bucket than the data supports.
    let app = TestApp::with_station_analytics_service(analytics_with_resolutions(&[
        (fixtures::CHANNEL_ID_A, 3600),
        (fixtures::CHANNEL_ID_B, 86_400),
    ]));
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["resolution_seconds"], 86_400);
    // The capability payload lists the week slots and marks the finer-than-daily
    // ones unavailable, from the same domain table the API validates against.
    let week = body["resolutions"]["week"]
        .as_array()
        .expect("the shell must expose the week resolution slots");
    assert_eq!(week.len(), 3);
    assert_eq!(week[0]["level"], "high");
    assert_eq!(week[0]["token"], "30m");
    assert_eq!(week[0]["available"], false);
    assert_eq!(week[1]["token"], "hour");
    assert_eq!(week[1]["available"], false);
    assert_eq!(week[2]["level"], "low");
    assert_eq!(week[2]["token"], "day");
    assert_eq!(week[2]["available"], true);
}

#[tokio::test]
async fn bff_station_detail_page_reports_a_null_resolution_when_unknown() {
    // The sample fixture carries no bounds widths: the field stays null and the
    // UI keeps every resolution selectable (today's behaviour).
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["resolution_seconds"].is_null());
    // An unknown width keeps every slot available, so nothing is disabled.
    let day = body["resolutions"]["day"]
        .as_array()
        .expect("the shell must expose the day resolution slots");
    assert!(day.iter().all(|slot| slot["available"] == true));
}

#[tokio::test]
async fn bff_station_detail_graphs_rejects_an_impossible_resolution_and_clamps_the_default() {
    let app = TestApp::with_station_analytics_service(analytics_with_resolutions(&[
        (fixtures::CHANNEL_ID_A, 86_400),
        (fixtures::CHANNEL_ID_B, 86_400),
    ]));
    let url = |resolution: &str| {
        format!(
            "/api/bff/station-detail/{}/graphs/week?as_of=2024-01-11T12:00:00Z&resolution={resolution}",
            fixtures::STATION_ID_A
        )
    };

    // An explicit token finer than the daily source is an impossible pair: 409,
    // and the body names the period and what the source can serve, instead of a
    // clamped payload the picker itself disables.
    for requested in ["30m", "hour"] {
        let (status, body) = app.get_json(&url(requested)).await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "requesting {requested} on a daily source must be rejected"
        );
        let error = body["error"].as_str().unwrap_or_default();
        assert!(
            error.contains("'week'"),
            "body must name the period: {error}"
        );
        assert!(
            error.contains("Supported resolutions: day"),
            "body must name the supported tokens: {error}"
        );
    }

    // A token the period does not offer at all (quarter is a year/multi-year
    // slot) is rejected for the same reason.
    let (status, _) = app.get_json(&url("quarter")).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // The *absent* token keeps the clamp: the week default (hour) is still
    // served as day buckets on this daily source.
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/week?as_of=2024-01-11T12:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["resolution"], "day",
        "the absent default must still be clamped to the native width"
    );
}

#[tokio::test]
async fn bff_station_detail_graphs_reports_the_requested_width_when_native_is_unknown() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/week?as_of=2024-01-11T12:00:00Z&resolution=hour",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    // No known native width -> no clamping, but the effective width is reported.
    assert_eq!(body["resolution"], "hour");
}

#[tokio::test]
async fn bff_station_detail_graphs_reports_the_timeframe_default_resolution() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/week?as_of=2024-01-11T12:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    // The week timeframe aggregates into 1-hour buckets by default.
    assert_eq!(body["resolution"], "hour");
}

#[tokio::test]
async fn bff_station_detail_graphs_rejects_unknown_timeframe() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/fortnight",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("unknown timeframe"),
        "an unknown timeframe should be rejected"
    );
}

#[tokio::test]
async fn bff_station_detail_graphs_custom_range_returns_graphs_without_previous() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/day?from=2023-01-01T00:00:00Z&to=2023-05-01T00:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    for field in [
        "current",
        "weekday_radar",
        "weekday_radar_previous",
        "hourly",
        "hourly_previous",
        "channel_pie",
        "per_channel",
    ] {
        assert!(
            body[field].is_array(),
            "a custom range should contain '{field}'"
        );
    }
    assert!(
        body["previous"].as_array().is_some_and(|p| p.is_empty()),
        "a custom range has no previous period"
    );
}

#[tokio::test]
async fn bff_station_detail_graphs_rejects_partial_or_inverted_custom_range() {
    let app = TestApp::new();
    // Only `from` present → 400 (both-or-neither).
    let (status, _) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/day?from=2023-01-01T00:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // `from` after `to` → 400.
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/graphs/day?from=2023-05-01T00:00:00Z&to=2023-01-01T00:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("from must be before to"),
        "an inverted range should be rejected"
    );
}

#[tokio::test]
async fn bff_station_detail_monthly_returns_totals() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/monthly",
            fixtures::STATION_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["monthly_totals"].is_array());
}

#[tokio::test]
async fn bff_station_detail_monthly_honors_as_of() {
    // The monthly card is a pure function of its URL, so it accepts and pins an
    // `as_of` reference time like the other windowed cards.
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-detail/{}/monthly?as_of=2024-01-11T12:00:00Z",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["monthly_totals"].is_array());
}

#[tokio::test]
async fn bff_station_overview_stats_honors_as_of_and_exclude_new_stations() {
    // The map-popup overview shares the detail computation and honors the same
    // `as_of` + Bike-Trends settings, so the popup and the detail page agree.
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/station-overview/{}/stats?as_of=2024-01-11T12:00:00Z&exclude_new_stations=true",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["total_bikes"].is_number());
    assert!(body["metrics"].is_array());
}

// ---------------------------------------------------------------------------
// Asset content stream: GET /api/bff/assets/{id}/content
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_asset_content_streams_bytes_with_correct_headers() {
    let app = TestApp::new();
    let response = app
        .send(
            axum::http::Method::GET,
            &format!("/api/bff/assets/{}/content", Uuid::from_u128(MOCK_ASSET_ID)),
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "image/svg+xml"
    );
    assert_eq!(response.headers().get("content-length").unwrap(), "3");
    assert_eq!(
        response.headers().get("etag").unwrap(),
        &format!("\"{}\"", "a".repeat(64))
    );
    assert_eq!(
        response.headers().get("cache-control").unwrap(),
        "public, max-age=31536000, immutable"
    );

    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .expect("body should be collectable")
        .to_bytes();
    assert_eq!(&bytes[..], b"img");
}

#[tokio::test]
async fn bff_asset_content_returns_304_when_if_none_match_matches() {
    let app = TestApp::new();
    let uri = format!("/api/bff/assets/{}/content", Uuid::from_u128(MOCK_ASSET_ID));
    let etag = format!("\"{}\"", "a".repeat(64));

    let response = app
        .send_with_header(axum::http::Method::GET, &uri, "if-none-match", &etag)
        .await;

    assert_eq!(
        response.status(),
        StatusCode::NOT_MODIFIED,
        "a matching If-None-Match answers 304 without streaming the object"
    );
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .expect("body should be collectable")
        .to_bytes();
    assert!(bytes.is_empty());
}

#[tokio::test]
async fn bff_asset_content_still_streams_when_if_none_match_differs() {
    let app = TestApp::new();
    let uri = format!("/api/bff/assets/{}/content", Uuid::from_u128(MOCK_ASSET_ID));

    // A stale/unknown validator must fall through to the full 200 response.
    let response = app
        .send_with_header(
            axum::http::Method::GET,
            &uri,
            "if-none-match",
            &format!("\"{}\"", "b".repeat(64)),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn bff_asset_content_unknown_asset_returns_404() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!("/api/bff/assets/{}/content", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().is_some());
}

// ---------------------------------------------------------------------------
// Station summary page: GET /api/bff/stations/summary
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bff_station_summary_returns_shell_and_card_sub_resources() {
    let app = TestApp::new();

    // The shell: image, station list, last update + HATEOAS links. No stats.
    let (status, body) = app
        .get_json(&format!("/api/bff/stations/summary{STATIONS_BBOX}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    let stations = body["stations"]
        .as_array()
        .expect("stations should be an array");
    assert_eq!(stations.len(), 1, "only positioned station A lies inside");
    assert_eq!(stations[0]["id"], fixtures::STATION_ID_A.to_string());
    assert_eq!(stations[0]["name"], "Station A");
    assert_eq!(stations[0]["latitude"], 51.9565);
    assert_eq!(stations[0]["channel_count"], 2);
    assert_eq!(body["last_update"], "2024-01-01T12:00:00Z");
    assert_eq!(
        body["image_url"],
        format!("/api/bff/assets/{}/content", Uuid::from_u128(MOCK_ASSET_ID))
    );
    for rel in [
        "self",
        "overview",
        "graphs_day",
        "graphs_week",
        "graphs_last_30_days",
        "graphs_year",
        "monthly",
    ] {
        assert!(
            body["_links"][rel]["href"].is_string(),
            "summary shell should carry a '{rel}' link"
        );
    }
    assert!(body.get("metrics").is_none());
    assert!(body.get("graphs").is_none());
    assert!(body.get("channel_count").is_none());

    // The overview card: aggregated channel count, all-time total and metrics.
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/overview{STATIONS_BBOX}"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["channel_count"], 2, "station A's two channels");
    // All-time total over station A's two channels: both sample measurements.
    assert_eq!(body["total_bikes"], 1379);
    let metrics = body["metrics"]
        .as_array()
        .expect("metrics should be an array");
    assert_eq!(metrics.len(), 4);
    let keys: Vec<&str> = metrics
        .iter()
        .map(|metric| metric["key"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        keys,
        vec!["last_day", "last_7_days", "last_month", "last_year"]
    );

    // One timeframe of graphs: aggregate + per-station nerd stats. The sample
    // measurements are not in any current window, so the series are empty.
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/graphs/week{STATIONS_BBOX}"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    for field in [
        "current",
        "previous",
        "weekday_radar",
        "weekday_radar_previous",
        "hourly",
        "hourly_previous",
        "station_pie",
        "per_station",
    ] {
        assert!(
            body[field].is_array(),
            "graphs/week should contain '{field}'"
        );
    }
    // The aggregate payload reports the width it bucketed by (week = hourly by
    // default), so the summary label derives from the response.
    assert_eq!(body["resolution"], "hour");

    // The monthly totals card.
    let (status, body) = app
        .get_json(&format!("/api/bff/stations/summary/monthly{STATIONS_BBOX}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["monthly_totals"].is_array());
}

#[tokio::test]
async fn bff_station_summary_shell_reports_the_coarsest_native_resolution() {
    // Station A's channels are hourly and daily: the shell reports the coarser
    // width, so the summary settings dialog disables what the data cannot honour.
    let app = TestApp::with_station_analytics_service(analytics_with_resolutions(&[
        (fixtures::CHANNEL_ID_A, 3600),
        (fixtures::CHANNEL_ID_B, 86_400),
    ]));
    let (status, body) = app
        .get_json(&format!("/api/bff/stations/summary{STATIONS_BBOX}"))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["resolution_seconds"], 86_400);
    // The coarsest width drives every period's availability server-side.
    let month = body["resolutions"]["last_30_days"]
        .as_array()
        .expect("the summary shell must expose the 30-day slots");
    assert_eq!(month[0]["token"], "hour");
    assert_eq!(month[0]["available"], false);
    assert_eq!(month[1]["token"], "day");
    assert_eq!(month[1]["available"], true);
}

#[tokio::test]
async fn bff_station_summary_shell_reports_a_null_resolution_when_unknown() {
    // The sample fixture carries no bounds widths: the shell stays null and the
    // dialog keeps every resolution selectable (today's behaviour).
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!("/api/bff/stations/summary{STATIONS_BBOX}"))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["resolution_seconds"].is_null());
}

#[tokio::test]
async fn bff_station_summary_overview_accepts_exclude_new_stations() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/overview{STATIONS_BBOX}&exclude_new_stations=true"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    // The factual totals stay untouched by the trend filter …
    assert_eq!(body["channel_count"], 2);
    assert_eq!(body["total_bikes"], 1379);
    // … and the four trend metrics are still returned.
    assert_eq!(
        body["metrics"]
            .as_array()
            .expect("metrics should be an array")
            .len(),
        4
    );
}

#[tokio::test]
async fn bff_station_summary_monthly_accepts_exclude_new_stations() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/monthly{STATIONS_BBOX}&exclude_new_stations=true"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["monthly_totals"].is_array(),
        "the monthly card still returns its totals under the Bike-Trends flag"
    );
}

#[tokio::test]
async fn bff_station_summary_rejects_inverted_bounds() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json("/api/bff/stations/summary?min_lat=52.0&min_lng=7.5&max_lat=51.9&max_lng=7.8")
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("bounds must be ordered"),
        "inverted bounds should be rejected"
    );
}

#[tokio::test]
async fn bff_station_summary_exclude_keeps_station_but_drops_it_from_aggregation() {
    let app = TestApp::new();

    // The shell still lists station A (so the map can gray it out) …
    let (status, body) = app
        .get_json(&format!("/api/bff/stations/summary{STATIONS_BBOX}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    let stations = body["stations"]
        .as_array()
        .expect("stations should be an array");
    assert_eq!(stations.len(), 1);
    assert_eq!(stations[0]["id"], fixtures::STATION_ID_A.to_string());

    // … but the overview card excludes its channels from the aggregation.
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/overview{STATIONS_BBOX}&exclude={}",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["channel_count"], 0);

    // The graphs card excludes the disabled station's per-station series too.
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/graphs/day{STATIONS_BBOX}&exclude={}",
            fixtures::STATION_ID_A
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["per_station"]
            .as_array()
            .expect("per_station should be an array")
            .len(),
        0,
        "no included station has data"
    );
}

#[tokio::test]
async fn bff_station_summary_rejects_invalid_exclude_id() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/overview{STATIONS_BBOX}&exclude=not-a-uuid"
        ))
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("invalid station id"),
        "a malformed exclude id should be rejected"
    );
}

#[tokio::test]
async fn bff_station_summary_aggregates_per_station_data() {
    let station = CountingStation {
        id: station_vo::Id(fixtures::STATION_ID_A),
        name: station_vo::Name("Station A".to_string()),
        description: station_vo::Description("First station".to_string()),
        external_datasource_id: None,
        data_source_id: Some(station_vo::DataSourceId(fixtures::DATA_SOURCE_ID_A)),
        coordinates: Some(station_vo::GeoCoordinates {
            latitude: 51.9565,
            longitude: 7.6152,
        }),
        // UTC keeps the windows deterministic.
        timezone: station_vo::Timezone("UTC".to_string()),
        image_asset_id: None,
        image_sha256: None,
        status: station_vo::Status::Active,
    };
    let channel = Channel {
        id: channel_vo::Id(fixtures::CHANNEL_ID_A),
        counting_station_id: channel_vo::CountingStationId(fixtures::STATION_ID_A),
        name: channel_vo::Name("Channel A1".to_string()),
        description: channel_vo::Description("Northbound lane".to_string()),
        external_datasource_id: None,
    };
    // Yesterday 12:00 UTC is inside the "last day", "current week", "last 30
    // days" and "current year" windows.
    let yesterday_noon = {
        let now = Utc::now();
        let yesterday = now.date_naive().pred_opt().expect("valid date");
        yesterday
            .and_hms_opt(12, 0, 0)
            .expect("valid time")
            .and_utc()
    };
    let measurement = Measurement {
        id: measurement_vo::Id(Uuid::new_v4()),
        value: measurement_vo::Value(17),
        channel_id: measurement_vo::ChannelId(fixtures::CHANNEL_ID_A),
        timestamp: measurement_vo::Timestamp(yesterday_noon),
        resolution_seconds: measurement_vo::ResolutionSeconds(3600),
        interval_end: None,
    };
    let service = Arc::new(StationAnalyticsService::new(
        Arc::new(MockCountingStationRepository::new(vec![station])),
        Arc::new(MockChannelRepository {
            channels: vec![channel],
        }),
        Arc::new(MockMeasurementRepository {
            measurements: vec![measurement],
            channel_resolutions: Default::default(),
        }),
        Arc::new(crate::adapter::driving::rest::tests::fixtures::sample_job_repository()),
        Arc::new(MockDataSourceRepository::default()),
    ));
    let app = TestApp::with_station_analytics_service(service);

    let (status, body) = app
        .get_json(&format!(
            "/api/bff/stations/summary/overview{STATIONS_BBOX}"
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    // The mock measurement repository aggregates scalar sums (used by the
    // overview metrics) but returns empty buckets, so the last-day metric
    // reflects yesterday's measurement end-to-end through the BFF.
    let metrics = body["metrics"]
        .as_array()
        .expect("metrics should be an array");
    let last_day = metrics
        .iter()
        .find(|metric| metric["key"] == "last_day")
        .expect("last_day metric present");
    assert_eq!(last_day["current"], 17);
    assert_eq!(body["channel_count"], 1, "station A's single channel");
    // The all-time total reflects the same single measurement.
    assert_eq!(body["total_bikes"], 17);
}

// ---------------------------------------------------------------------------
// Data-sources: GET /api/bff/data-sources + /api/bff/data-sources/{id}
// ---------------------------------------------------------------------------

#[tokio::test]
async fn data_sources_overview_lists_each_source_with_counts() {
    let app = TestApp::new();
    let (status, body) = app.get_json("/api/bff/data-sources").await;

    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items should be an array");
    assert_eq!(
        items.len(),
        1,
        "the mock analytics reports the sample source"
    );
    let item = &items[0];
    assert_eq!(item["name"], "Münster");
    assert_eq!(item["provider_type"], "münster_opendata_github_provider");
    assert_eq!(item["station_count"], 1);
    assert_eq!(item["channel_count"], 1);
    assert_eq!(
        item["image_url"], "",
        "no logo -> empty so the UI falls back to the SVG"
    );
}

#[tokio::test]
async fn data_source_detail_returns_badge_flags_and_the_computation_time() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/data-sources/{}",
            fixtures::DATA_SOURCE_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Münster");
    assert_eq!(body["station_count"], 1);
    assert_eq!(body["channel_count"], 1);
    assert_eq!(body["has_historical"], false);
    assert_eq!(body["has_real_time"], false);
    assert_eq!(body["has_full_current_year"], false);
    assert_eq!(
        body["coverage_checked_until"], "2026-10-01T00:00:00Z",
        "the payload dates the coverage answer so the UI can say when it was last checked"
    );
    assert_eq!(body["image_url"], "");
    assert_eq!(
        body["aggregates_computed_at"], "2026-09-03T08:00:00Z",
        "the payload says when its aggregates were computed"
    );
    assert!(
        body.get("stations").is_none(),
        "the map stations have their own endpoint now (the map must not wait for this payload)"
    );
    assert_eq!(body["last_import"], serde_json::Value::Null);
    assert_eq!(
        body["imported_until"],
        serde_json::Value::Null,
        "the sample source has no import watermark yet"
    );
}

#[tokio::test]
async fn data_source_stations_returns_the_map_markers() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/data-sources/{}/stations",
            fixtures::DATA_SOURCE_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Münster", "the map's accessible label");
    let stations = body["stations"]
        .as_array()
        .expect("stations should be an array");
    assert_eq!(
        stations.len(),
        1,
        "the mock analytics reports one positioned station"
    );
    assert_eq!(stations[0]["name"], "Münster station");
    assert!(stations[0]["latitude"].is_number());
    assert_eq!(stations[0]["status"], "active");
}

#[tokio::test]
async fn data_source_stations_unknown_source_is_not_found() {
    let app = TestApp::new();
    let (status, _) = app
        .get_json(&format!(
            "/api/bff/data-sources/{}/stations",
            Uuid::new_v4()
        ))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn data_source_status_returns_the_newest_run() {
    let app = TestApp::new();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/data-sources/{}/status",
            fixtures::DATA_SOURCE_ID_A
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    let run = &body["last_import"];
    assert_eq!(run["status"], "FAILED", "the mock's newest run failed");
    assert_eq!(run["error_count"], 2);
    assert!(run["started_at"].is_string());
}

#[tokio::test]
async fn data_source_status_unknown_source_is_not_found() {
    let app = TestApp::new();
    let (status, _) = app
        .get_json(&format!("/api/bff/data-sources/{}/status", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_data_source_sections_are_live_and_not_stored() {
    let app = TestApp::new();
    for path in ["", "/stations", "/status"] {
        let uri = format!("/api/bff/data-sources/{}{path}", fixtures::DATA_SOURCE_ID_A);
        let response = app.send(axum::http::Method::GET, &uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri} should return 200");
        assert_eq!(
            response.headers().get("cache-control").unwrap(),
            "no-store",
            "{uri} is live and must not be cached"
        );
    }
}

#[tokio::test]
async fn data_source_detail_unknown_source_is_not_found() {
    let app = TestApp::new();
    let (status, _) = app
        .get_json(&format!("/api/bff/data-sources/{}", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn data_source_imports_defaults_to_the_last_50_runs() {
    let app = TestApp::new();
    let id = Uuid::new_v4();
    let (status, body) = app
        .get_json(&format!("/api/bff/data-sources/{id}/imports"))
        .await;

    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items must be an array");
    assert_eq!(items.len(), 50, "the default page renders the last 50 runs");
    assert_eq!(body["total"], 55);
    assert_eq!(body["offset"], 0);
    assert_eq!(body["limit"], 50);
    // The average covers all 54 finished runs (60s each); the failed one is
    // excluded even though it is on the visible page.
    assert_eq!(body["average_duration_seconds"], 60);

    // Newest first: the failed run precedes the finished ones.
    assert_eq!(items[0]["status"], "FAILED");
    assert_eq!(items[0]["failure_message"], "provider unreachable");
    assert_eq!(items[0]["error_count"], 2);
    assert_eq!(items[1]["status"], "FINISHED");
    assert_eq!(items[1]["duration_seconds"], 60);
    assert_eq!(items[1]["added_measurements"], 10);
    assert_eq!(items[1]["added_stations"], 2);
    assert_eq!(items[1]["warning_count"], 1);

    assert_eq!(
        body["_links"]["self"]["href"],
        format!("/api/bff/data-sources/{id}/imports?offset=0&limit=50")
    );
    assert_eq!(
        body["_links"]["next"]["href"],
        format!("/api/bff/data-sources/{id}/imports?offset=50&limit=50")
    );
    assert_eq!(
        body["_links"]["prev"],
        serde_json::Value::Null,
        "the first page has no previous link"
    );
    assert_eq!(body["_links"]["root"]["href"], "/api/v1");
}

#[tokio::test]
async fn data_source_imports_pages_forward_and_back() {
    let app = TestApp::new();
    let id = Uuid::new_v4();
    let (status, body) = app
        .get_json(&format!(
            "/api/bff/data-sources/{id}/imports?offset=50&limit=50"
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items must be an array");
    assert_eq!(items.len(), 5, "the second page holds the remaining 5 runs");
    assert_eq!(body["total"], 55);
    assert_eq!(body["offset"], 50);
    assert_eq!(body["limit"], 50);
    assert_eq!(body["average_duration_seconds"], 60);
    assert_eq!(
        body["_links"]["prev"]["href"],
        format!("/api/bff/data-sources/{id}/imports?offset=0&limit=50")
    );
    assert_eq!(
        body["_links"]["next"],
        serde_json::Value::Null,
        "the last page has no next link"
    );
}

#[tokio::test]
async fn data_source_imports_honors_a_custom_limit_and_clamps_zero() {
    let app = TestApp::new();
    let id = Uuid::new_v4();

    let (status, body) = app
        .get_json(&format!(
            "/api/bff/data-sources/{id}/imports?offset=10&limit=5"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().expect("items must be an array");
    assert_eq!(items.len(), 5);
    assert_eq!(body["offset"], 10);
    assert_eq!(body["limit"], 5);
    assert_eq!(
        body["_links"]["prev"]["href"],
        format!("/api/bff/data-sources/{id}/imports?offset=5&limit=5")
    );
    assert_eq!(
        body["_links"]["next"]["href"],
        format!("/api/bff/data-sources/{id}/imports?offset=15&limit=5")
    );

    let (status, body) = app
        .get_json(&format!("/api/bff/data-sources/{id}/imports?limit=0"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["limit"], 1, "a zero limit is clamped to one row");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1));
}
