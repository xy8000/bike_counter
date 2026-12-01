//! Application service exposing the database storage footprint to the BFF.
//!
//! Sizes are cheap catalog lookups, but the dialog can be reopened (and several
//! operators can poll it) while nothing measurable changes within seconds, so
//! the assembled footprint is reused for a short TTL — the same shape as
//! [`ProviderHealthCache`](crate::core::application::provider_health_cache).
//!
//! Only **successful** reads are cached: a transient database failure must be
//! retried on the next request instead of being pinned for the whole TTL.
//!
//! The 30 s TTL is not the freshness bound the operator sees: the BFF serves the
//! payload with `Cache-Control: max-age=60, stale-while-revalidate=300`, so the
//! browser may revalidate later and freshness is therefore "at most ~5 minutes in
//! a tab that stays open".

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::core::domain::database_storage::model::DatabaseFootprint;
use crate::core::domain::database_storage::repository_port::StorageFootprintReader;
use crate::core::domain::database_storage::service_port::DatabaseStorageServicePort;
use crate::core::domain::error::DomainError;

/// How long a footprint is reused before the catalogs are read again.
pub const DEFAULT_STORAGE_FOOTPRINT_TTL: Duration = Duration::from_secs(30);

/// Caches the footprint of the [`StorageFootprintReader`] for a short TTL.
pub struct DatabaseStorageService {
    reader: Arc<dyn StorageFootprintReader>,
    ttl: Duration,
    cached: Mutex<Option<(Instant, DatabaseFootprint)>>,
}

impl DatabaseStorageService {
    /// Wraps `reader` with a cache that reuses a footprint for `ttl`.
    pub fn new(reader: Arc<dyn StorageFootprintReader>, ttl: Duration) -> Self {
        Self {
            reader,
            ttl,
            cached: Mutex::new(None),
        }
    }

    /// Wraps `reader` with the default 30 s TTL.
    pub fn with_default_ttl(reader: Arc<dyn StorageFootprintReader>) -> Self {
        Self::new(reader, DEFAULT_STORAGE_FOOTPRINT_TTL)
    }

    /// The current footprint, reading the catalogs only when the cached value is
    /// missing or older than the TTL.
    ///
    /// The mutex is only held to read or store the cached value, never while the
    /// catalog queries run, so a slow database cannot block a concurrent cached
    /// read.
    ///
    /// Concurrent misses are not single-flighted: after the TTL expires, N
    /// parallel requests each read the catalogs (the same accepted trade-off as
    /// `ProviderHealthCache`).
    pub fn cached_footprint(&self) -> Result<DatabaseFootprint, DomainError> {
        {
            let guard = self
                .cached
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((fetched_at, footprint)) = guard.as_ref()
                && fetched_at.elapsed() < self.ttl
            {
                return Ok(footprint.clone());
            }
        }

        let footprint = self.reader.footprint()?;
        let mut guard = self
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some((Instant::now(), footprint.clone()));
        Ok(footprint)
    }
}

// The two methods must keep different names: `self.footprint()` here would
// silently recurse into the trait method if the inherent method were renamed.
impl DatabaseStorageServicePort for DatabaseStorageService {
    fn footprint(&self) -> Result<DatabaseFootprint, DomainError> {
        self.cached_footprint()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::Utc;

    use super::*;
    use crate::core::domain::database_storage::model::TableFootprint;

    fn footprint(database_bytes: u64) -> DatabaseFootprint {
        DatabaseFootprint {
            database_bytes,
            tables: vec![TableFootprint {
                name: "measurements".to_string(),
                total_bytes: database_bytes / 2,
                heap_bytes: database_bytes / 4,
                index_bytes: database_bytes / 4,
                row_estimate: 42,
                dead_tuples: 0,
                last_autovacuum: Some(Utc::now()),
            }],
        }
    }

    /// Reader double: counts the catalog reads and returns a fixed result (or a
    /// fixed error) so the caching behaviour is observable.
    struct CountingReader {
        calls: Arc<AtomicUsize>,
        result: Result<DatabaseFootprint, String>,
    }

    impl StorageFootprintReader for CountingReader {
        fn footprint(&self) -> Result<DatabaseFootprint, DomainError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.result.clone().map_err(DomainError::Unavailable)
        }
    }

    fn reader(
        result: Result<DatabaseFootprint, String>,
    ) -> (Arc<CountingReader>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let reader = Arc::new(CountingReader {
            calls: calls.clone(),
            result,
        });
        (reader, calls)
    }

    #[test]
    fn the_footprint_is_reused_within_the_ttl() {
        let (reader, calls) = reader(Ok(footprint(1024)));
        let service = DatabaseStorageService::new(reader, Duration::from_secs(60));

        let first = service.cached_footprint().unwrap();
        let second = service.cached_footprint().unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 1, "one catalog read");
        assert_eq!(second, first);
        assert_eq!(second.table_bytes(), 512);
    }

    #[test]
    fn the_footprint_is_reevaluated_after_the_ttl() {
        let (reader, calls) = reader(Ok(footprint(2048)));
        let service = DatabaseStorageService::new(reader, Duration::ZERO);

        service.cached_footprint().unwrap();
        let second = service.cached_footprint().unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 2, "TTL elapsed");
        assert_eq!(second.database_bytes, 2048);
    }

    #[test]
    fn unavailable_is_propagated_and_never_cached() {
        let (reader, calls) = reader(Err("insufficient privilege".to_string()));
        let service = DatabaseStorageService::new(reader, Duration::from_secs(60));

        let first = service.cached_footprint();
        let second = service.cached_footprint();

        assert!(matches!(first, Err(DomainError::Unavailable(_))));
        assert!(matches!(second, Err(DomainError::Unavailable(_))));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a failed read must not be pinned for the TTL"
        );
    }
}
