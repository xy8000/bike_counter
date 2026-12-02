//! Driving (inbound) port for reading the maintenance window. Implemented by
//! the in-process `MaintenanceService`; consumed by the REST gate and the
//! `/api/v1/maintenance` handler.

use crate::core::domain::maintenance::view::MaintenanceView;

pub trait MaintenanceStatusPort: Send + Sync {
    /// The window as it is right now, with `observed_at` stamped by the server.
    fn current(&self) -> MaintenanceView;
}
