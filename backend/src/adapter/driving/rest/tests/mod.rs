//! Integration tests for the REST driving adapter.
//!
//! The suite is split into focused modules by concern:
//!
//! - [`mocks`]: in-memory repositories standing in for the real database
//! - [`fixtures`]: deterministic sample data (IDs and domain entities)
//! - [`root`]: root discovery, Swagger UI, OpenAPI and router behaviour
//! - [`middleware`]: request-id propagation, panic isolation, body limits
//! - [`admin_auth`]: bearer authentication of the data-mutating routes
//! - [`counting_stations`], [`channels`], [`measurements`], [`data_sources`]: per-resource endpoint tests
//! - [`dto`]: structural unit checks for the HATEOAS DTOs
//!
//! [`TestApp`] wraps the full Axum router and exposes small request helpers so
//! individual tests stay short and focused. The `*_admin` constructors configure
//! an `admin_token`, which is what registers the data-mutating routes at all;
//! the default constructors serve the read-only surface.

pub mod admin_auth;
pub mod bff;
pub mod channels;
pub mod counting_stations;
pub mod data_sources;
pub mod dto;
pub mod fixtures;
pub mod health;
pub mod jobs;
pub mod maintenance;
pub mod measurements;
pub mod messages;
pub mod middleware;
pub mod mocks;
pub mod opendata;
pub mod persistent_state;
pub mod root;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

use crate::adapter::driving::rest::{RestApiAdapter, RestApiConfig, RestServices};
use crate::core::application::counting_station_service::CountingStationService;
use crate::core::application::database_storage_service::DatabaseStorageService;
use crate::core::application::maintenance_service::MaintenanceService;
use crate::core::application::persistent_state_service::PersistentStateService;
use crate::core::application::provider_health_cache::ProviderHealthCache;
use crate::core::application::provider_message_service::ProviderMessageService;
use crate::core::application::station_analytics::StationAnalyticsService;
use crate::core::domain::assets::asset_storage_port::AssetStorage;
use crate::core::domain::data_source::service_port::{
    DataSourceServicePort, PersistentStateServicePort, ProviderMessageServicePort,
};
use crate::core::domain::database_storage::service_port::DatabaseStorageServicePort;
use crate::core::domain::health::service_port::HealthServicePort;
use crate::core::domain::health::{HealthService, HealthStatus};
use crate::core::domain::jobs::service_port::JobServicePort;
use crate::core::domain::opendata::service_port::OpenDataServicePort;
use crate::core::domain::station_analytics::service_port::StationAnalyticsServicePort;
use fixtures::sample_job_repository;
use mocks::{
    MockDataSourceRepository, MockJobRepository, mock_health_service, sample_asset_service,
    sample_asset_storage, sample_channel_service, sample_counting_station_service,
    sample_data_source_analytics_service, sample_data_source_service,
    sample_database_storage_service, sample_job_service, sample_measurement_service,
    sample_opendata_service, sample_opendata_storage, sample_persistent_state_service,
    sample_provider_health_cache, sample_provider_health_cache_for,
    sample_provider_message_service, sample_station_analytics_service,
};

/// The admin token configured by the `*_admin` constructors.
pub const TEST_ADMIN_TOKEN: &str = "test-admin-token-0123456789";

/// HTTP policy with the data-mutating routes registered behind the test token.
fn admin_config() -> RestApiConfig {
    RestApiConfig::new(
        Some(Arc::from(TEST_ADMIN_TOKEN)),
        RestApiConfig::default().max_concurrent_requests(),
    )
}

/// The collaborators the REST suite exercises, plus one setter per collaborator
/// a test actually overrides.
///
/// This is the test-side counterpart of `main.rs`'s bundle: a test starts from
/// the mock-backed default and names only the service it cares about, instead
/// of repeating sixteen positional arguments (and having to edit all of them
/// when a new capability lands).
impl RestServices {
    /// Every collaborator served by the in-memory mocks, with a healthy
    /// PostgreSQL indicator. The HTTP policy is not part of the bundle; the
    /// `TestApp` constructors pass it to [`RestApiAdapter::new`].
    fn for_tests() -> Self {
        Self {
            counting_station_service: sample_counting_station_service(),
            channel_service: sample_channel_service(),
            measurement_service: sample_measurement_service(),
            data_source_service: sample_data_source_service(MockDataSourceRepository::default()),
            job_service: sample_job_service(sample_job_repository()),
            health_service: mock_health_service(HealthStatus::Up),
            database_storage_service: sample_database_storage_service(),
            provider_health: sample_provider_health_cache(),
            persistent_state_service: sample_persistent_state_service(),
            provider_message_service: sample_provider_message_service(),
            station_analytics_service: sample_station_analytics_service(),
            data_source_analytics_service: sample_data_source_analytics_service(),
            asset_service: sample_asset_service(),
            asset_storage: sample_asset_storage(),
            opendata_service: sample_opendata_service(),
            opendata_storage: sample_opendata_storage(),
            maintenance_status: Arc::new(MaintenanceService::idle()),
        }
    }

    fn with_counting_station_service(mut self, service: Arc<CountingStationService>) -> Self {
        self.counting_station_service = service;
        self
    }

    fn with_data_source_service(
        mut self,
        service: Arc<dyn DataSourceServicePort + Send + Sync>,
    ) -> Self {
        self.data_source_service = service;
        self
    }

    fn with_job_service(mut self, service: Arc<dyn JobServicePort + Send + Sync>) -> Self {
        self.job_service = service;
        self
    }

    /// Also replaces the provider-health cache: `/health/providers` reports the
    /// informational indicators of the health service, so the two must agree.
    fn with_health_service(
        mut self,
        service: Arc<dyn HealthServicePort + Send + Sync>,
        provider_health: Arc<ProviderHealthCache>,
    ) -> Self {
        self.health_service = service;
        self.provider_health = provider_health;
        self
    }

    fn with_database_storage_service(
        mut self,
        service: Arc<dyn DatabaseStorageServicePort + Send + Sync>,
    ) -> Self {
        self.database_storage_service = service;
        self
    }

    fn with_persistent_state_service(
        mut self,
        service: Arc<dyn PersistentStateServicePort + Send + Sync>,
    ) -> Self {
        self.persistent_state_service = service;
        self
    }

    fn with_provider_message_service(
        mut self,
        service: Arc<dyn ProviderMessageServicePort + Send + Sync>,
    ) -> Self {
        self.provider_message_service = service;
        self
    }

    fn with_station_analytics_service(
        mut self,
        service: Arc<dyn StationAnalyticsServicePort + Send + Sync>,
    ) -> Self {
        self.station_analytics_service = service;
        self
    }

    fn with_opendata(
        mut self,
        service: Arc<dyn OpenDataServicePort + Send + Sync>,
        storage: Arc<dyn AssetStorage>,
    ) -> Self {
        self.opendata_service = service;
        self.opendata_storage = storage;
        self
    }

    fn with_maintenance(mut self, service: Arc<MaintenanceService>) -> Self {
        self.maintenance_status = service;
        self
    }
}

/// Wraps the router under test and provides request helpers.
pub struct TestApp {
    router: Router,
}

impl TestApp {
    /// Wires the adapter over an explicit services bundle and HTTP policy.
    fn with_services(services: RestServices, config: RestApiConfig) -> Self {
        Self {
            router: RestApiAdapter::new(services, config).router(),
        }
    }

    /// Builds a read-only router (no admin routes) backed by the in-memory mock
    /// repositories and a healthy mock PostgreSQL indicator.
    pub fn new() -> Self {
        Self::with_health(mock_health_service(HealthStatus::Up))
    }

    /// Builds a router with the data-mutating routes enabled.
    pub fn new_with_admin() -> Self {
        Self::with_all_and_config(
            sample_job_repository(),
            MockDataSourceRepository::default(),
            mock_health_service(HealthStatus::Up),
            admin_config(),
        )
    }

    /// Builds a read-only router with a custom health service (used to exercise
    /// the readiness 503 path).
    pub fn with_health(health_service: Arc<HealthService>) -> Self {
        Self::with_repositories(MockDataSourceRepository::default(), health_service)
    }

    /// Builds a read-only router with a custom data-source repository and health
    /// service.
    pub fn with_repositories(
        data_source_repository: MockDataSourceRepository,
        health_service: Arc<HealthService>,
    ) -> Self {
        Self::with_all(
            sample_job_repository(),
            data_source_repository,
            health_service,
        )
    }

    /// Builds a router with a custom data-source repository, a custom health
    /// service and the admin routes enabled (used by the `imported_until`
    /// mutation tests).
    pub fn with_repositories_and_admin(
        data_source_repository: MockDataSourceRepository,
        health_service: Arc<HealthService>,
    ) -> Self {
        Self::with_all_and_config(
            sample_job_repository(),
            data_source_repository,
            health_service,
            admin_config(),
        )
    }

    /// Builds a read-only router with a custom job repository.
    pub fn with_jobs(job_repository: MockJobRepository) -> Self {
        Self::with_all(
            job_repository,
            MockDataSourceRepository::default(),
            mock_health_service(HealthStatus::Up),
        )
    }

    /// Builds a router with a custom persistent-state service. The admin routes
    /// are enabled because every mutating endpoint of that resource is guarded.
    pub fn with_persistent_state_service(
        persistent_state_service: Arc<PersistentStateService>,
    ) -> Self {
        Self::with_services(
            RestServices::for_tests().with_persistent_state_service(persistent_state_service),
            admin_config(),
        )
    }

    /// Builds a read-only router with a custom provider-message service (used by
    /// the messages endpoint tests).
    pub fn with_provider_message_service(
        provider_message_service: Arc<ProviderMessageService>,
    ) -> Self {
        Self::with_services(
            RestServices::for_tests().with_provider_message_service(provider_message_service),
            RestApiConfig::default(),
        )
    }

    /// Builds a read-only router with a custom station-analytics service (used by
    /// the BFF station/summary tests that need real per-station data).
    pub fn with_station_analytics_service(
        station_analytics_service: Arc<StationAnalyticsService>,
    ) -> Self {
        Self::with_services(
            RestServices::for_tests().with_station_analytics_service(station_analytics_service),
            RestApiConfig::default(),
        )
    }

    /// Builds a read-only router with a custom counting-station service (used by
    /// the BFF map-marker tests that need a specific station `status`).
    pub fn with_counting_station_service(
        counting_station_service: Arc<CountingStationService>,
    ) -> Self {
        Self::with_services(
            RestServices::for_tests().with_counting_station_service(counting_station_service),
            RestApiConfig::default(),
        )
    }

    /// Builds a read-only router backed by the given in-memory repositories.
    fn with_all(
        job_repository: MockJobRepository,
        data_source_repository: MockDataSourceRepository,
        health_service: Arc<HealthService>,
    ) -> Self {
        Self::with_all_and_config(
            job_repository,
            data_source_repository,
            health_service,
            RestApiConfig::default(),
        )
    }

    /// Builds a router from the in-memory repositories with an explicit HTTP
    /// policy (the `admin_token` decides whether the mutating routes exist).
    fn with_all_and_config(
        job_repository: MockJobRepository,
        data_source_repository: MockDataSourceRepository,
        health_service: Arc<HealthService>,
        config: RestApiConfig,
    ) -> Self {
        Self::with_all_services(
            job_repository,
            data_source_repository,
            health_service,
            config,
            sample_database_storage_service(),
        )
    }

    /// Builds a read-only router with a custom database-storage service (the BFF
    /// storage test drives the "catalogs unreadable" path with it).
    pub fn with_database_storage_service(
        database_storage_service: Arc<DatabaseStorageService>,
    ) -> Self {
        Self::with_all_services(
            sample_job_repository(),
            MockDataSourceRepository::default(),
            mock_health_service(HealthStatus::Up),
            RestApiConfig::default(),
            database_storage_service,
        )
    }

    /// The shared tail of every in-memory router: the real adapter over the mock
    /// repositories, with the database-storage service injected.
    fn with_all_services(
        job_repository: MockJobRepository,
        data_source_repository: MockDataSourceRepository,
        health_service: Arc<HealthService>,
        config: RestApiConfig,
        database_storage_service: Arc<DatabaseStorageService>,
    ) -> Self {
        // `/health/providers` reports the informational indicators of the same
        // health service, so a test that configures providers sees them there.
        let provider_health = sample_provider_health_cache_for(health_service.clone());
        let services = RestServices::for_tests()
            .with_health_service(health_service, provider_health)
            .with_data_source_service(sample_data_source_service(data_source_repository))
            .with_job_service(sample_job_service(job_repository))
            .with_database_storage_service(database_storage_service);
        Self::with_services(services, config)
    }

    /// Builds a read-only router with custom OpenData read-model service and
    /// object storage (used by the opendata index/file tests).
    pub fn with_opendata(
        opendata_service: Arc<dyn OpenDataServicePort + Send + Sync>,
        opendata_storage: Arc<dyn AssetStorage>,
    ) -> Self {
        Self::with_services(
            RestServices::for_tests().with_opendata(opendata_service, opendata_storage),
            RestApiConfig::default(),
        )
    }

    /// Builds a read-only router with a custom maintenance window (used by the
    /// gate tests: active windows answer 503 on data routes).
    pub fn with_maintenance(maintenance: Arc<MaintenanceService>) -> Self {
        Self::with_services(
            RestServices::for_tests().with_maintenance(maintenance),
            RestApiConfig::default(),
        )
    }

    /// Sends a `GET` request and returns the `(status, JSON body)` pair.
    pub async fn get_json(&self, uri: &str) -> (StatusCode, Value) {
        let response = self.send(Method::GET, uri).await;
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body should be collectable")
            .to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    /// Sends an arbitrary request and returns the raw response (for status-only checks).
    pub async fn send(&self, method: Method, uri: &str) -> axum::response::Response {
        self.request(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .expect("valid request body"),
        )
        .await
    }

    /// Sends a request with a single extra header and returns the raw response
    /// (used for conditional-request checks such as `If-None-Match`).
    pub async fn send_with_header(
        &self,
        method: Method,
        uri: &str,
        header_name: &'static str,
        header_value: &str,
    ) -> axum::response::Response {
        self.request(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header_name, header_value)
                .body(Body::empty())
                .expect("valid request body"),
        )
        .await
    }

    /// Sends a request with an optional JSON body and returns the raw response.
    pub async fn send_json(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> axum::response::Response {
        let body = body.map(|value| value.to_string()).unwrap_or_default();
        self.request(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .expect("valid request body"),
        )
        .await
    }

    /// Sends a request with an `Authorization: Bearer <token>` header and an
    /// optional JSON body (used by the admin-auth tests).
    pub async fn send_json_with_bearer(
        &self,
        method: Method,
        uri: &str,
        token: &str,
        body: Option<Value>,
    ) -> axum::response::Response {
        let body = body.map(|value| value.to_string()).unwrap_or_default();
        self.request(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body))
                .expect("valid request body"),
        )
        .await
    }

    /// Sends a mutating request with the configured test admin token and no body.
    pub async fn send_admin(&self, method: Method, uri: &str) -> axum::response::Response {
        self.send_with_header(
            method,
            uri,
            "authorization",
            &format!("Bearer {TEST_ADMIN_TOKEN}"),
        )
        .await
    }

    /// Sends a mutating request with the configured test admin token and an
    /// optional JSON body, returning `(status, JSON body)`.
    pub async fn request_admin_json(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        self.request_json_with_bearer(method, uri, TEST_ADMIN_TOKEN, body)
            .await
    }

    /// Sends a request with an optional JSON body and returns `(status, JSON body)`.
    pub async fn request_json_with_bearer(
        &self,
        method: Method,
        uri: &str,
        token: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        Self::json_response(self.send_json_with_bearer(method, uri, token, body).await).await
    }

    /// Runs a fully built request through the router.
    async fn request(&self, request: Request<Body>) -> axum::response::Response {
        self.router
            .clone()
            .oneshot(request)
            .await
            .expect("router should respond")
    }

    /// Collects a response body and decodes it as JSON (`Null` when it is not).
    async fn json_response(response: axum::response::Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body should be collectable")
            .to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }
}

/// Asserts that `GET /{path}/{id}` returns 404 with an error message mentioning `id`.
pub async fn assert_not_found(app: &TestApp, path: &str, id: Uuid) {
    let uri = format!("{path}/{id}");
    let (status, body) = app.get_json(&uri).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains(&id.to_string()),
        "expected error message to mention {id}, got: {}",
        body["error"]
    );
}
