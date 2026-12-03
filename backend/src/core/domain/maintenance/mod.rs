//! Business domain module for the database maintenance window.
//!
//! A maintenance window exists while the backend is applying database
//! migrations. It is a pure aggregate: the ordered steps, their transitions and
//! the invariant that at most one of them is running. The HTTP adapter reads it
//! through [`status_port::MaintenanceStatusPort`]; the migration runner is the
//! only writer, and it lives in the same process (a maintenance window is by
//! definition single-process — no table, no shared volume).
//!
//! - Model: [`window::MaintenanceWindow`], [`window::MaintenanceStep`],
//!   [`window::StepStatus`].
//! - Drift-free read model: [`view::MaintenanceView`], [`view::MaintenanceStepView`]
//!   (timestamps only, no HTTP/serde concerns).
//! - Driving port: [`status_port::MaintenanceStatusPort`].

pub mod runner_port;
pub mod status_port;
pub mod view;
pub mod window;

pub use runner_port::{MigrationObserver, MigrationRunner};
pub use status_port::MaintenanceStatusPort;
pub use view::{MaintenanceStepView, MaintenanceView};
pub use window::{MaintenanceError, MaintenanceWindow};
