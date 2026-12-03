//! Read model of the maintenance window, handed to the HTTP adapter.
//!
//! `observed_at` is the server clock at the moment the view was produced, so a
//! client can compute `updated Xs ago` as `observed_at - last_validated_at`
//! without trusting its own clock.

use chrono::{DateTime, Utc};

/// One step of the window as reported to clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceStepView {
    pub name: String,
    /// `pending`, `running`, `done` or `failed` (the wire representation).
    pub status: &'static str,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub last_validated_at: Option<DateTime<Utc>>,
}

/// The whole window as reported to clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceView {
    /// `true` until the window has been explicitly finished after the services
    /// were published. A step list that is fully `done` is not enough: the
    /// gate must keep short-circuiting until the real router exists.
    pub active: bool,
    pub started_at: Option<DateTime<Utc>>,
    /// Server clock when this view was built.
    pub observed_at: DateTime<Utc>,
    pub steps: Vec<MaintenanceStepView>,
}
