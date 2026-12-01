//! Driven port for the persisted per-data-source analytics read model.
//!
//! The store keeps exactly one row per data source. Only the import job and the
//! on-demand fallback write it; the detail endpoint reads it. The SQL lives in
//! the Postgres adapter, never here.

use crate::core::domain::data_source::data_source::value_objects::Id as DataSourceId;
use crate::core::domain::error::DomainError;

use super::read_model::DataSourceAnalyticsSnapshot;

/// Persistence of the per-data-source analytics snapshot.
pub trait DataSourceAnalyticsSnapshotStore: Send + Sync {
    /// The stored snapshot of `id`, if one was ever computed.
    fn find(&self, id: DataSourceId) -> Result<Option<DataSourceAnalyticsSnapshot>, DomainError>;

    /// Inserts or replaces the snapshot of its data source.
    fn upsert(&self, snapshot: &DataSourceAnalyticsSnapshot) -> Result<(), DomainError>;

    /// Marks the stored snapshot stale without touching its numbers, so the
    /// last known good snapshot survives a failed import until the next read
    /// recomputes it. A no-op when no row exists.
    fn mark_stale(&self, id: DataSourceId) -> Result<(), DomainError>;
}
