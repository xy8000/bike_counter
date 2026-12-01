//! Driving (inbound) port for the database storage footprint. Implemented by
//! [`DatabaseStorageService`](crate::core::application::database_storage_service::DatabaseStorageService);
//! consumed by the BFF storage handler.

use crate::core::domain::database_storage::model::DatabaseFootprint;
use crate::core::domain::error::DomainError;

pub trait DatabaseStorageServicePort: Send + Sync {
    /// The storage footprint served to the header info dialog. May be served
    /// from a short-lived cache: catalog sizes move slowly.
    fn footprint(&self) -> Result<DatabaseFootprint, DomainError>;
}
