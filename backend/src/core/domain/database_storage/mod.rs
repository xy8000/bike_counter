//! Read model + ports for the **database storage footprint** shown in the
//! header info dialog.
//!
//! The model deliberately carries **bytes only** (and plain counters): the
//! frontend formats them, so nothing here depends on a locale, a `pg_size_pretty`
//! string or a presentation decision. The footprint is produced by the
//! [`StorageFootprintReader`] driven port (implemented by the Postgres adapter,
//! the only place that knows `pg_*`) and served through the
//! [`DatabaseStorageServicePort`] driving port.
//!
//! [`StorageFootprintReader`]: repository_port::StorageFootprintReader
//! [`DatabaseStorageServicePort`]: service_port::DatabaseStorageServicePort

pub mod model;
pub mod repository_port;
pub mod service_port;
