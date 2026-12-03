//! The public maintenance endpoint, answered while the window is active *and*
//! after it ends.

use axum::extract::State;
use axum::response::Json;

use super::AppState;
use crate::adapter::driving::rest::dto::MaintenanceStatusDto;

#[utoipa::path(
    get,
    path = "/api/v1/maintenance",
    tag = "Maintenance",
    responses(
        (status = 200, description = "Current maintenance window: the ordered migration steps, the one running and when it was last validated", body = MaintenanceStatusDto)
    )
)]
pub async fn get_maintenance(State(state): State<AppState>) -> Json<MaintenanceStatusDto> {
    Json(MaintenanceStatusDto::from(
        state.maintenance_status.current(),
    ))
}
