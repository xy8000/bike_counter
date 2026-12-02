//! Readiness gate for the startup maintenance window.
//!
//! While migrations run the HTTP listener must answer, but every data route
//! must refuse to serve half-migrated data. Two pieces share this module:
//!
//! - [`maintenance_gate`], an axum middleware used by the real router (and by
//!   the HTTP tests): `/api/v1/maintenance` and every `/health*` route pass,
//!   everything else answers `503` + `Retry-After: 5` while the window is
//!   active.
//! - [`BootstrapGate`], the production entry point. It binds *before* the
//!   services exist, answers the maintenance and health routes itself, and
//!   forwards to the real router (published through [`BootstrapGate::publish`])
//!   once the window has ended. Until then it answers `503`, so a request can
//!   never observe a half-built `AppState`.

use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Json, Response};
use tower::ServiceExt;

use crate::adapter::driving::rest::dto::{
    HealthDto, MaintenanceStatusDto, MaintenanceUnavailableDto,
};
use crate::core::domain::health::{HealthComponent, HealthStatus};
use crate::core::domain::maintenance::MaintenanceStatusPort;

/// The always-answerable maintenance endpoint.
pub const MAINTENANCE_PATH: &str = "/api/v1/maintenance";
/// Seconds a client should wait before retrying a gated route.
pub const RETRY_AFTER_SECONDS: u32 = 5;

/// The `503` returned for every gated data route while the window is active.
pub fn maintenance_unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, HeaderValue::from_static("5"))],
        Json(MaintenanceUnavailableDto {
            maintenance: true,
            retry_after_seconds: RETRY_AFTER_SECONDS,
        }),
    )
        .into_response()
}

/// `true` for the routes that must be answered while the gate is closed.
pub fn is_public_path(path: &str) -> bool {
    path == MAINTENANCE_PATH || path == "/health" || path.starts_with("/health/")
}

/// The middleware wrapped around the real router. It is the innermost layer, so
/// a gated response still carries the request id and the trace span.
pub async fn maintenance_gate(
    State(status): State<Arc<dyn MaintenanceStatusPort + Send + Sync>>,
    request: Request,
    next: Next,
) -> Response {
    if is_public_path(request.uri().path()) {
        return next.run(request).await;
    }
    if status.current().active {
        return maintenance_unavailable();
    }
    next.run(request).await
}

/// The startup router: answers the public routes itself and forwards to the
/// real router once it has been published. Health routes answer from this
/// module while the window is active because the real health service does not
/// exist yet.
pub struct BootstrapGate {
    status: Arc<dyn MaintenanceStatusPort + Send + Sync>,
    inner: OnceLock<Router>,
}

impl BootstrapGate {
    pub fn new(status: Arc<dyn MaintenanceStatusPort + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            status,
            inner: OnceLock::new(),
        })
    }

    /// The router handed to `axum::serve` before the services are built.
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .fallback(dispatch)
            .with_state(Arc::clone(self))
    }

    /// Publishes the fully built router. Called exactly once, after the last
    /// migration step and the service construction, immediately before the
    /// window is finished.
    pub fn publish(&self, router: Router) -> Result<(), Router> {
        self.inner.set(router)
    }
}

async fn dispatch(State(gate): State<Arc<BootstrapGate>>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    if path == MAINTENANCE_PATH {
        return Json(MaintenanceStatusDto::from(gate.status.current())).into_response();
    }
    // Keep the gate closed until the real router exists: the window may have
    // been finished, but serving a half-built state is worse than a 503.
    let suspended = gate.status.current().active || gate.inner.get().is_none();
    if is_public_path(&path) {
        if suspended {
            return health_during_maintenance(&path);
        }
    } else if suspended {
        return maintenance_unavailable();
    }
    forward(&gate, request).await
}

/// Forwards to the published router. Only reached when it exists.
async fn forward(gate: &BootstrapGate, request: Request) -> Response {
    match gate.inner.get() {
        Some(router) => match router.clone().oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        },
        None => maintenance_unavailable(),
    }
}

/// Health answers while the window is active. Liveness stays `200` (the process
/// is alive and deliberately serving), readiness reports `503` because the data
/// routes are not usable yet.
fn health_during_maintenance(path: &str) -> Response {
    if path == "/health" || path == "/health/live" {
        return Json(HealthDto::simple("up")).into_response();
    }
    let component = HealthComponent {
        name: "maintenance".to_string(),
        status: HealthStatus::Down("database migrations are running".to_string()),
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(HealthDto::with_components("not_ready", vec![component])),
    )
        .into_response()
}
