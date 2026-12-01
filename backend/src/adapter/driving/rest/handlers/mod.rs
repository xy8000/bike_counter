//! HTTP handlers for the REST API, split per resource.
//!
//! [`AppState`], the shared [`map_domain_error`] mapping and the [`blocking`]
//! helper live here; each resource has its own submodule. Every handler (and
//! its utoipa `__path_*` companion) is re-exported at this module's root so
//! existing imports like `rest::handlers::*` keep working unchanged.

mod channels;
mod counting_stations;
mod data_sources;
mod health;
mod jobs;
mod measurements;
mod opendata;
mod persistent_state;
mod root;

pub use self::channels::*;
pub use self::counting_stations::*;
pub use self::data_sources::*;
pub use self::health::*;
pub use self::jobs::*;
pub use self::measurements::*;
pub use self::opendata::*;
pub use self::persistent_state::*;
pub use self::root::*;

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::Json;

use crate::adapter::driving::rest::dto::ErrorResponseDto;
use crate::core::application::provider_health_cache::ProviderHealthCache;
use crate::core::domain::assets::asset_storage_port::AssetStorage;
use crate::core::domain::assets::service_port::AssetServicePort;
use crate::core::domain::channels::service_port::ChannelServicePort;
use crate::core::domain::counting_stations::service_port::CountingStationServicePort;
use crate::core::domain::data_source::service_port::DataSourceServicePort;
use crate::core::domain::data_source::service_port::PersistentStateServicePort;
use crate::core::domain::data_source::service_port::ProviderMessageServicePort;
use crate::core::domain::data_source_analytics::DataSourceAnalyticsServicePort;
use crate::core::domain::database_storage::service_port::DatabaseStorageServicePort;
use crate::core::domain::error::DomainError;
use crate::core::domain::health::service_port::HealthServicePort;
use crate::core::domain::jobs::service_port::JobServicePort;
use crate::core::domain::measurements::service_port::MeasurementServicePort;
use crate::core::domain::opendata::service_port::OpenDataServicePort;
use crate::core::domain::station_analytics::service_port::StationAnalyticsServicePort;

/// Every core collaborator the REST driving adapter needs, bundled so that
/// wiring a new read model is one more field here instead of one more
/// positional argument at every call site.
///
/// Construction is always explicit (named fields): there is deliberately no
/// `Default`, so adding a field breaks every builder — `main.rs` and the test
/// harness — instead of silently defaulting a collaborator that then answers
/// with the wrong (empty) service.
///
/// [`AppState`] carries the same collaborators as axum state. This type is the
/// constructor-side bundle; collapsing the two is a separate change (see
/// `plans/190_rest_services_struct_plan.md`).
pub struct RestServices {
    pub counting_station_service: Arc<dyn CountingStationServicePort + Send + Sync>,
    pub channel_service: Arc<dyn ChannelServicePort + Send + Sync>,
    pub measurement_service: Arc<dyn MeasurementServicePort + Send + Sync>,
    pub data_source_service: Arc<dyn DataSourceServicePort + Send + Sync>,
    pub job_service: Arc<dyn JobServicePort + Send + Sync>,
    pub health_service: Arc<dyn HealthServicePort + Send + Sync>,
    pub database_storage_service: Arc<dyn DatabaseStorageServicePort + Send + Sync>,
    pub provider_health: Arc<ProviderHealthCache>,
    pub persistent_state_service: Arc<dyn PersistentStateServicePort + Send + Sync>,
    pub provider_message_service: Arc<dyn ProviderMessageServicePort + Send + Sync>,
    pub station_analytics_service: Arc<dyn StationAnalyticsServicePort + Send + Sync>,
    pub data_source_analytics_service: Arc<dyn DataSourceAnalyticsServicePort + Send + Sync>,
    pub asset_service: Arc<dyn AssetServicePort>,
    pub asset_storage: Arc<dyn AssetStorage>,
    pub opendata_service: Arc<dyn OpenDataServicePort + Send + Sync>,
    pub opendata_storage: Arc<dyn AssetStorage>,
}

impl From<RestServices> for AppState {
    /// One field per collaborator; the two definitions are the same list.
    fn from(services: RestServices) -> Self {
        Self {
            counting_station_service: services.counting_station_service,
            channel_service: services.channel_service,
            measurement_service: services.measurement_service,
            data_source_service: services.data_source_service,
            job_service: services.job_service,
            health_service: services.health_service,
            database_storage_service: services.database_storage_service,
            provider_health: services.provider_health,
            persistent_state_service: services.persistent_state_service,
            provider_message_service: services.provider_message_service,
            station_analytics_service: services.station_analytics_service,
            data_source_analytics_service: services.data_source_analytics_service,
            asset_service: services.asset_service,
            asset_storage: services.asset_storage,
            opendata_service: services.opendata_service,
            opendata_storage: services.opendata_storage,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub counting_station_service: Arc<dyn CountingStationServicePort + Send + Sync>,
    pub channel_service: Arc<dyn ChannelServicePort + Send + Sync>,
    pub measurement_service: Arc<dyn MeasurementServicePort + Send + Sync>,
    pub data_source_service: Arc<dyn DataSourceServicePort + Send + Sync>,
    pub job_service: Arc<dyn JobServicePort + Send + Sync>,
    /// Readiness gates on this one only (Postgres).
    pub health_service: Arc<dyn HealthServicePort + Send + Sync>,
    /// Database storage footprint (header info dialog); cached in the service.
    pub database_storage_service: Arc<dyn DatabaseStorageServicePort + Send + Sync>,
    /// Informational provider/storage reachability; never gates readiness.
    pub provider_health: Arc<ProviderHealthCache>,
    pub persistent_state_service: Arc<dyn PersistentStateServicePort + Send + Sync>,
    pub provider_message_service: Arc<dyn ProviderMessageServicePort + Send + Sync>,
    pub station_analytics_service: Arc<dyn StationAnalyticsServicePort + Send + Sync>,
    pub data_source_analytics_service: Arc<dyn DataSourceAnalyticsServicePort + Send + Sync>,
    pub asset_service: Arc<dyn AssetServicePort>,
    pub asset_storage: Arc<dyn AssetStorage>,
    /// OpenData file-registry read model (indices + file lookups).
    pub opendata_service: Arc<dyn OpenDataServicePort + Send + Sync>,
    /// Dedicated object storage holding the immutable opendata files.
    pub opendata_storage: Arc<dyn AssetStorage>,
}

/// Default `offset`/`limit` for the measurements endpoint. `limit` has no upper
/// bound: when the client omits it, 5000 rows are returned.
const DEFAULT_PAGE_OFFSET: usize = 0;
const DEFAULT_PAGE_LIMIT: usize = 5000;

pub(crate) fn map_domain_error(error: DomainError) -> (StatusCode, Json<ErrorResponseDto>) {
    match error {
        DomainError::NotFound(id) => (
            StatusCode::NOT_FOUND,
            Json(ErrorResponseDto {
                error: format!("Entity with id {} not found", id),
            }),
        ),
        // Never leak the raw database/provider error to the client; log it
        // server-side and return a generic message.
        DomainError::Database(err) => {
            tracing::error!("Internal database error: {err}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponseDto {
                    error: "Internal server error".to_string(),
                }),
            )
        }
        DomainError::Provider(err) => {
            tracing::error!("Internal provider error: {err}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponseDto {
                    error: "Internal server error".to_string(),
                }),
            )
        }
        DomainError::InvalidQuery(message) => (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponseDto {
                error: format!("Invalid request: {}", message),
            }),
        ),
        // A capability the deployment does not provide (e.g. the database role
        // may not read the storage catalogs): 503 with a fixed sentence, the
        // detailed reason only goes to the log.
        DomainError::Unavailable(reason) => {
            tracing::warn!("Capability unavailable: {reason}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorResponseDto {
                    error: "This information is unavailable".to_string(),
                }),
            )
        }

        // `Cancelled` is internal control flow for the job worker loops; it must
        // never reach the REST boundary. Log it defensively and return a generic
        // error rather than leaking internals.
        DomainError::Cancelled => {
            tracing::error!("Internal cancellation signal leaked to the REST boundary");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponseDto {
                    error: "Internal server error".to_string(),
                }),
            )
        }
    }
}

/// Runs a blocking service call on the tokio blocking thread pool.
///
/// The synchronous `postgres` crate spins up its own internal runtime via
/// `block_on`, which panics ("Cannot start a runtime from within a runtime")
/// when invoked on a tokio worker thread. All blocking service calls must
/// therefore go through `tokio::task::spawn_blocking`.
pub(crate) async fn blocking<T, F>(f: F) -> Result<T, DomainError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, DomainError> + Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|join_error| {
        DomainError::Database(format!("Blocking task failed: {}", join_error))
    })?
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use super::map_domain_error;
    use crate::core::domain::error::DomainError;

    #[test]
    fn maps_database_errors_to_generic_internal_server_error() {
        let (status, body) = map_domain_error(DomainError::Database("boom".to_string()));
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        // The raw database error must not leak to the client.
        assert_eq!(body.0.error, "Internal server error");
        assert!(!body.0.error.contains("boom"));
    }

    #[test]
    fn maps_provider_errors_to_generic_internal_server_error() {
        let (status, body) = map_domain_error(DomainError::Provider("nope".to_string()));
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body.0.error, "Internal server error");
        assert!(!body.0.error.contains("nope"));
    }
}
