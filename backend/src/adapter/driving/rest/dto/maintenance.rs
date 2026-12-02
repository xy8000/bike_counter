//! Wire shape of the maintenance window (`GET /api/v1/maintenance`) and of the
//! gate's 503 body.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::core::domain::maintenance::{MaintenanceStepView, MaintenanceView};

/// One migration step as reported by the maintenance endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceStepDto {
    pub name: String,
    /// `pending`, `running`, `done` or `failed`.
    pub status: String,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Last real database round trip that validated this step.
    pub last_validated_at: Option<DateTime<Utc>>,
}

/// The maintenance window. When idle the step list and `startedAt` are omitted:
/// `{"active": false, "serverTime": "…"}`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceStatusDto {
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// Server clock at response time, so the client can compute the age of
    /// `lastValidatedAt` without trusting its own clock.
    pub server_time: DateTime<Utc>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<MaintenanceStepDto>,
}

impl From<MaintenanceView> for MaintenanceStatusDto {
    fn from(view: MaintenanceView) -> Self {
        Self {
            active: view.active,
            started_at: view.started_at,
            server_time: view.observed_at,
            // An idle window reports no steps: the client only needs the
            // `active: false` signal, and the contract stays one shape per state.
            steps: if view.active {
                view.steps.into_iter().map(step_dto).collect()
            } else {
                Vec::new()
            },
        }
    }
}

fn step_dto(step: MaintenanceStepView) -> MaintenanceStepDto {
    MaintenanceStepDto {
        name: step.name,
        status: step.status.to_string(),
        started_at: step.started_at,
        finished_at: step.finished_at,
        last_validated_at: step.last_validated_at,
    }
}

/// The body of every gated data route while the window is active.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceUnavailableDto {
    pub maintenance: bool,
    pub retry_after_seconds: u32,
}
