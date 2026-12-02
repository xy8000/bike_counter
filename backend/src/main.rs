use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::Router;
use include_dir::{Dir, include_dir};
use uuid::Uuid;

use crate::adapter::driven::configuration_toml_adapter::ConfigurationTomlAdapter;
use crate::adapter::driven::data_provider_factory::DataProviderFactoryImpl;
use crate::adapter::driven::opendata_file_generator::OpendataFileGenerator;
use crate::adapter::driven::postgres::pool::PgPool;
use crate::adapter::driven::postgres::{
    PostgresAssetRepository, PostgresChannelRepository, PostgresCountingStationRepository,
    PostgresDataSourceAnalyticsRepository, PostgresDataSourceRepository,
    PostgresDatabaseStorageRepository, PostgresHealthCheck, PostgresImportRunRepository,
    PostgresJobRepository, PostgresMeasurementRepository, PostgresOpenDataFileRepository,
    PostgresOpenDataMeasurementReader, PostgresPersistentStateRepository,
    PostgresProviderMessageRepository, RefineryMigrationRunner, create_pool_only,
};
use crate::adapter::driven::provider_handles::ProviderHandles;
use crate::adapter::driven::s3_asset_storage::{AssetStorageHealth, S3AssetStorage};
use crate::adapter::driven::tiles_init::TilesInit;
use crate::adapter::driving::job_scheduler;
use crate::adapter::driving::rest::maintenance::BootstrapGate;
use crate::adapter::driving::rest::{RestApiAdapter, RestApiConfig, RestServices};
use crate::core::application::asset_cleanup_service::AssetCleanupService;
use crate::core::application::asset_service::AssetService;
use crate::core::application::channel_service::ChannelService;
use crate::core::application::counting_station_service::CountingStationService;
use crate::core::application::data_import_service::DataImportService;
use crate::core::application::data_source_analytics_service::DataSourceAnalyticsService;
use crate::core::application::data_source_service::DataSourceService;
use crate::core::application::data_source_update_service::DataSourceUpdateService;
use crate::core::application::database_storage_service::DatabaseStorageService;
use crate::core::application::job_reconciliation_service::JobReconciliationService;
use crate::core::application::job_service::JobService;
use crate::core::application::maintenance_service::MaintenanceService;
use crate::core::application::measurement_rollup_service::MeasurementRollupService;
use crate::core::application::measurement_service::MeasurementService;
use crate::core::application::opendata_export_service::OpenDataExportService;
use crate::core::application::opendata_service::OpenDataService;
use crate::core::application::persistent_state_service::PersistentStateService;
use crate::core::application::provider_health_cache::ProviderHealthCache;
use crate::core::application::provider_message_service::ProviderMessageService;
use crate::core::application::startup_service::{StartupError, StartupService};
use crate::core::application::station_analytics::StationAnalyticsService;
use crate::core::application::tiles_update_service::TilesUpdateService;
use crate::core::domain::assets::asset::BuiltinImage;
use crate::core::domain::assets::asset::value_objects::{ContentType, ObjectKey};
use crate::core::domain::assets::asset_storage_port::AssetStorage;
use crate::core::domain::assets::service_port::AssetServicePort;
use crate::core::domain::configuration::configuration::Configuration;
use crate::core::domain::configuration::configuration::value_objects::AssetStorageConfiguration;
use crate::core::domain::configuration::repository_port::ConfigurationRepository;
use crate::core::domain::data_source::persistent_state_port::PersistentStateHandleFactory;
use crate::core::domain::data_source::provider_port::ProviderMessageSinkFactory;
use crate::core::domain::health::{HealthService, ServiceHealthIndicator};
use crate::core::domain::maintenance::{MaintenanceStatusPort, MigrationRunner};
use crate::core::domain::tiles::provisioning_port::TilesProvisioningPort;

/// The built-in images embedded in the binary (idempotently synced to Garage at
/// startup). Every file in `backend/assets/` becomes a `builtin/{path}` object —
/// content type inferred from the extension — so the registry can never drift
/// from the folder: adding or removing a file there is enough, and stale
/// builtins are removed by [`AssetService::sync_builtin_images`]. The station
/// fallback resolves by `DEFAULT_IMAGE_OBJECT_KEY` (see [`AssetService`]).
static ASSET_DIR: Dir = include_dir!("$CARGO_MANIFEST_DIR/assets");

fn builtin_images() -> Vec<BuiltinImage> {
    let mut images: Vec<BuiltinImage> = ASSET_DIR
        .files()
        .filter_map(|file| {
            let path = file.path();
            let extension = path.extension()?.to_str()?;
            let content_type = content_type_for(extension)?;
            Some(BuiltinImage {
                object_key: ObjectKey(format!("builtin/{}", path.display())),
                content_type: ContentType(content_type.to_string()),
                bytes: file.contents().to_vec(),
            })
        })
        .collect();
    // Deterministic order so the sync behaves identically across runs.
    images.sort_by(|a, b| a.object_key.0.cmp(&b.object_key.0));
    images
}

/// Content type for the image extensions we ship in `backend/assets/`. Files
/// with any other extension are skipped by [`builtin_images`].
fn content_type_for(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "svg" => Some("image/svg+xml"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

mod adapter;
mod core;

/// Installs the global tracing subscriber so every log line carries an RFC 3339
/// UTC timestamp and a level. Must run before anything is logged. `RUST_LOG`
/// overrides the default `info` filter (e.g. `RUST_LOG=debug`).
fn init_tracing() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_env_filter())
        .with_timer(tracing_subscriber::fmt::time::UtcTime::rfc_3339())
        .init();
}

/// The log filter used by [`init_tracing`]: `RUST_LOG` when set and parseable,
/// otherwise the `info` default.
fn tracing_env_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))
}

/// Whether the CLI was invoked with the standalone `tiles` subcommand
/// (`bike_counter tiles`), which builds the basemap out-of-band and exits.
fn is_tiles_subcommand(args: &[String]) -> bool {
    args.get(1).map(String::as_str) == Some("tiles")
}

fn main() {
    // Structured logging first, so every subsequent line is timestamped.
    init_tracing();

    // `main` is pure dependency wiring: it constructs adapters and lets the
    // domain decide what happens at startup. No startup logic lives here.
    let configuration_repository =
        Arc::new(ConfigurationTomlAdapter::new("config.toml".to_string()));

    let configuration =
        Arc::new(configuration_repository.read_configuration().expect(
            "Failed to read configuration from file. Please check the file path and format.",
        ));
    let database_configuration = configuration.database().clone();
    let maps_configuration = configuration.maps().clone();

    // Random per-instance identity used to claim jobs (multi-instance-safe job
    // scheduling/cancellation). Regenerated on every startup.
    let instance_id = Uuid::new_v4();

    // The self-hosted basemap is mandatory but no longer blocks startup: the
    // HTTP server binds and the app reports ready immediately, while the
    // scheduled `TilesUpdateService` builds the archive in the background on
    // first boot (or whenever it is missing) and refreshes it atomically on the
    // `[maps]` cron schedule. The standalone `bike_counter tiles` subcommand
    // below builds it out-of-band (`make tiles`).
    let tiles_init: Arc<dyn TilesProvisioningPort> = Arc::new(TilesInit::new(maps_configuration));

    // Standalone basemap build: `bike_counter tiles` runs only the tiles init
    // step (used by `make tiles` / `make tiles-update`) and exits. It needs no
    // database, only the `[maps]` configuration.
    if is_tiles_subcommand(&std::env::args().collect::<Vec<_>>()) {
        if let Err(error) = tiles_init.ensure_available() {
            tracing::error!("Failed to build tiles: {error}");
            std::process::exit(1);
        }
        return;
    }

    // Log a redacted summary. NEVER print the full `DatabaseConfiguration` via
    // Debug, as it contains the plaintext password.
    tracing::info!(
        "Loaded configuration: database_url={} user={} database_name={}",
        database_configuration.database_url(),
        database_configuration.user(),
        database_configuration.database_name()
    );

    // Create the shared pool WITHOUT running the migrations. The HTTP listener
    // binds first and the maintenance gate serves every data route with a 503
    // while the migrations run; the real router is published only after the
    // services are built. The synchronous `postgres` crate must not run on a
    // tokio worker, so the migration task and the service construction both go
    // through `spawn_blocking`.
    let pool = create_pool_only(&database_configuration, configuration.database_pool())
        .unwrap_or_else(|err| panic!("Failed to initialize Postgres connection pool: {err:?}"));

    // The window names the migrations that are actually pending plus the
    // synthetic `connect` step. Planning it before the bind means the first
    // request already sees the real step list.
    let migration_runner = RefineryMigrationRunner::new(database_configuration.clone());
    let pending = migration_runner
        .pending_steps()
        .unwrap_or_else(|err| panic!("Failed to read the pending migrations: {err:?}"));
    let mut step_names = Vec::with_capacity(pending.len() + 1);
    step_names.push(CONNECT_STEP.to_string());
    step_names.extend(pending);
    let maintenance = Arc::new(
        MaintenanceService::plan(step_names)
            .unwrap_or_else(|err| panic!("Failed to plan the maintenance window: {err}")),
    );
    // The pool probe above is the connect step; the listener does not exist
    // yet, so recording its start/end here is enough to keep the list truthful.
    maintenance
        .begin_step(CONNECT_STEP)
        .expect("the planned connect step is pending");
    maintenance
        .complete_step(CONNECT_STEP)
        .expect("the connect step is running");

    // One process-wide tokio runtime: the HTTP server, the migration task and
    // the schedulers all run on it, and both storage adapters bridge their
    // blocking methods into it through a `Handle` instead of each owning its own
    // multi-thread runtime.
    let runtime = tokio::runtime::Runtime::new().expect("Failed to create tokio runtime");
    let runtime_handle = runtime.handle().clone();

    let addr = SocketAddr::from(([0, 0, 0, 0], 8080));
    let gate = BootstrapGate::new(maintenance.clone());
    let gate_router = gate.router();

    tracing::info!("Starting Bike Counter API server on http://{}", addr);
    tracing::info!("Swagger UI available at http://localhost:8080/swagger-ui/");

    if let Err(err) = runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        // The server runs for the whole lifetime of the process; the services
        // are started behind it and the gate opens when they are published.
        let server = axum::serve(listener, gate_router);
        tokio::spawn(async move {
            start_services(
                pool,
                migration_runner,
                configuration,
                configuration_repository,
                tiles_init,
                runtime_handle,
                instance_id,
                maintenance,
                gate,
            )
            .await;
        });
        server.await
    }) {
        tracing::error!("REST API server error: {:?}", err);
    }
}

/// The synthetic first step: establishing the initial database connection.
const CONNECT_STEP: &str = "connect";

/// How long a failed migration window stays up before the process exits
/// non-zero. Long enough for an open maintenance page to show the failed step;
/// short enough that the orchestrator retries promptly.
const MIGRATION_FAILURE_GRACE: StdDuration = StdDuration::from_secs(30);

/// Closes the maintenance window, then publishes the real router.
///
/// Ordering is deliberate: finishing **before** publishing means a failed
/// `finish` can never leave a published router behind an active window, which
/// would answer every data route with 503 until the process restarts. The gate
/// still keeps data routes closed through this gap (it suspends whenever no
/// router is published), so the window does not reopen early.
fn finish_window_and_publish(
    gate: &BootstrapGate,
    maintenance: &MaintenanceService,
    router: Router,
) -> Result<(), String> {
    maintenance
        .finish()
        .map_err(|error| format!("could not close the maintenance window: {error}"))?;
    gate.publish(router)
        .map_err(|_| "the bootstrap gate already has a router".to_string())
}

/// Everything the runtime needs from the composition root once the migrations
/// have finished. The services are only built here — after the last migration —
/// so the handler layer never observes a half-built `AppState`.
struct Composition {
    services: RestServices,
    config: RestApiConfig,
    data_source_update_service: Arc<DataSourceUpdateService>,
    asset_cleanup_service: Arc<AssetCleanupService>,
    tiles_update_service: Arc<TilesUpdateService>,
    opendata_export_service: Arc<OpenDataExportService>,
    measurement_rollup_service: Arc<MeasurementRollupService>,
    job_reconciliation_service: Arc<JobReconciliationService>,
}

/// Runs the migrations behind the gate, builds the services, publishes the real
/// router and only then finishes the maintenance window (so the gate stays
/// closed through the construction gap).
#[allow(clippy::too_many_arguments)]
async fn start_services(
    pool: PgPool,
    migration_runner: RefineryMigrationRunner,
    configuration: Arc<Configuration>,
    configuration_repository: Arc<dyn ConfigurationRepository + Send + Sync>,
    tiles_init: Arc<dyn TilesProvisioningPort>,
    runtime_handle: tokio::runtime::Handle,
    instance_id: Uuid,
    maintenance: Arc<MaintenanceService>,
    gate: Arc<BootstrapGate>,
) {
    // The heartbeat uses its own pooled connection, so it keeps ticking while
    // the migration holds the dedicated migration connection.
    let heartbeat = tokio::spawn(maintenance_heartbeat(pool.clone(), maintenance.clone()));

    tracing::info!("Starting DB-Migrations");
    let migration_maintenance = maintenance.clone();
    let migrations = tokio::task::spawn_blocking(move || {
        migration_maintenance.run_migrations(&migration_runner)
    })
    .await;

    // The heartbeat only validates a running step: stop it as soon as the
    // runner returns, success or failure.
    heartbeat.abort();

    match migrations {
        Ok(Ok(_applied)) => {}
        Ok(Err(error)) => {
            // The window is still active and the failed step is recorded (the
            // runner's observer did that), so the gate keeps answering 503 with
            // the failed step visible. Never publish the services on a partial
            // schema: stay up for a short grace period so the page can show the
            // failure, then exit non-zero and let the orchestrator restart us.
            tracing::error!("Fatal: database migration failed: {error:?}");
            tokio::time::sleep(MIGRATION_FAILURE_GRACE).await;
            std::process::exit(1);
        }
        Err(error) => {
            tracing::error!("Fatal: migration task failed: {error}");
            tokio::time::sleep(MIGRATION_FAILURE_GRACE).await;
            std::process::exit(1);
        }
    }

    let scheduler_configuration = configuration.clone();
    let maintenance_status: Arc<dyn MaintenanceStatusPort + Send + Sync> = maintenance.clone();
    let composition = tokio::task::spawn_blocking(move || {
        compose(
            pool,
            configuration,
            configuration_repository,
            tiles_init,
            runtime_handle,
            instance_id,
            maintenance_status,
        )
    })
    .await;
    let composition = match composition {
        Ok(composition) => composition,
        Err(error) => {
            tracing::error!("Fatal: service construction panicked: {error}");
            std::process::exit(1);
        }
    };

    let Composition {
        services,
        config,
        data_source_update_service,
        asset_cleanup_service,
        tiles_update_service,
        opendata_export_service,
        measurement_rollup_service,
        job_reconciliation_service,
    } = composition;
    let rest_adapter = RestApiAdapter::new(services, config);
    if let Err(error) = finish_window_and_publish(&gate, &maintenance, rest_adapter.router()) {
        tracing::error!("Fatal: {error}");
        std::process::exit(1);
    }
    tracing::info!("Maintenance window closed: the application is ready");

    if scheduler_configuration.scheduled_jobs_enabled() {
        // Background schedulers: one per scheduled job type, each running at
        // startup (if the job never succeeded) and then on its own CRON
        // schedule. Skipped entirely when scheduled_jobs_enabled = false
        // (e.g. the offline Playwright e2e setup).
        tokio::spawn(job_scheduler::run_scheduler(
            data_source_update_service,
            scheduler_configuration
                .data_source_update_cron()
                .to_string(),
        ));
        tokio::spawn(job_scheduler::run_scheduler(
            asset_cleanup_service,
            scheduler_configuration.asset_cleanup_cron().to_string(),
        ));
        tokio::spawn(job_scheduler::run_scheduler(
            tiles_update_service,
            scheduler_configuration.maps().update_cron().to_string(),
        ));
        tokio::spawn(job_scheduler::run_scheduler(
            opendata_export_service,
            scheduler_configuration.opendata_export_cron().to_string(),
        ));
        tokio::spawn(job_scheduler::run_scheduler(
            measurement_rollup_service,
            scheduler_configuration
                .measurement_rollup_cron()
                .to_string(),
        ));
        // The job watcher reconciles stale/cancelled jobs on a fixed short
        // interval independent of the (possibly sparse) cron schedules.
        tokio::spawn(job_scheduler::run_job_watcher(
            job_reconciliation_service,
            StdDuration::from_secs(30),
        ));
    } else {
        tracing::warn!(
            "scheduled_jobs_enabled = false: the data-source update, asset cleanup, \
             tiles update and opendata export jobs will NOT be scheduled; only the \
             one-off measurement rollup backfill runs"
        );
        // The analytics read model is served from the rollup tables, which only
        // the `measurement_rollup` job populates. Even in offline setups (the
        // Playwright e2e seeds a fixture and disables all scheduled jobs), run
        // the rollup backfill once in the background so the graphs/overviews
        // have data; it never reaches out to providers.
        tokio::spawn(async move {
            let _ =
                tokio::task::spawn_blocking(move || measurement_rollup_service.run_if_due()).await;
        });
    }
}

/// A 2 s ticker that runs `SELECT 1` on its own pooled connection and records
/// the round trip as the running step's validation. This is what "updated X s
/// ago" means: an actual database round trip, not a timestamp set optimistically.
async fn maintenance_heartbeat(pool: PgPool, maintenance: Arc<MaintenanceService>) {
    let mut ticker = tokio::time::interval(StdDuration::from_secs(2));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        let pool = pool.clone();
        let started = std::time::Instant::now();
        let probe = tokio::task::spawn_blocking(move || {
            let mut client = pool.get().map_err(|error| error.to_string())?;
            client
                .execute("SELECT 1", &[])
                .map_err(|error| error.to_string())?;
            Ok::<(), String>(())
        })
        .await;
        match probe {
            Ok(Ok(())) => {
                maintenance.validate();
                tracing::debug!(
                    age_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    "maintenance heartbeat ok"
                );
            }
            Ok(Err(error)) => tracing::warn!(%error, "maintenance heartbeat failed"),
            Err(error) => tracing::warn!(%error, "maintenance heartbeat task failed"),
        }
    }
}

/// Builds every driven adapter and core service from the shared pool. Runs on a
/// blocking thread after the last migration, never on a tokio worker (the
/// synchronous `postgres` client would panic there).
#[allow(clippy::too_many_arguments)]
fn compose(
    pool: PgPool,
    configuration: Arc<Configuration>,
    configuration_repository: Arc<dyn ConfigurationRepository + Send + Sync>,
    tiles_init: Arc<dyn TilesProvisioningPort>,
    runtime_handle: tokio::runtime::Handle,
    instance_id: Uuid,
    maintenance_status: Arc<dyn MaintenanceStatusPort + Send + Sync>,
) -> Composition {
    let counting_station_repo = Arc::new(PostgresCountingStationRepository::new(&pool));
    let channel_repo = Arc::new(PostgresChannelRepository::new(&pool));
    let measurement_repo = Arc::new(PostgresMeasurementRepository::new(&pool));
    let data_source_repo = Arc::new(PostgresDataSourceRepository::new(&pool));
    let job_repo = Arc::new(PostgresJobRepository::new(&pool));
    let persistent_state_repo = Arc::new(PostgresPersistentStateRepository::new(&pool));
    let provider_message_repo = Arc::new(PostgresProviderMessageRepository::new(&pool));
    let import_run_repo = Arc::new(PostgresImportRunRepository::new(&pool));

    // Opaque per-data-source persistent state, exposed through the core and
    // handed (scoped) to each provider at startup.
    let persistent_state_service = Arc::new(PersistentStateService::new(
        persistent_state_repo.clone(),
        data_source_repo.clone(),
    ));

    // The domain decides what happens at startup: read the configuration, build
    // a provider per data source, sync the persisted data sources, attach a
    // scoped persistent-state handle and a scoped provider-message sink per
    // provider, and prepare health indicators.
    // The driven adapter builds the scoped provider handles from the store
    // ports; StartupService consumes them through the two factory ports.
    let provider_handles = Arc::new(ProviderHandles::new(
        persistent_state_repo.clone(),
        provider_message_repo.clone(),
    ));
    let startup_service = StartupService::new(
        configuration_repository,
        data_source_repo.clone(),
        Arc::new(DataProviderFactoryImpl),
        provider_handles.clone() as Arc<dyn PersistentStateHandleFactory>,
        provider_handles as Arc<dyn ProviderMessageSinkFactory>,
    );
    let startup = match startup_service.run() {
        Ok(startup) => startup,
        Err(StartupError::Configuration(error)) => {
            panic!("Failed to start: configuration is invalid: {error}")
        }
        Err(StartupError::Database(error)) => {
            panic!("Failed to start: could not sync data sources: {error:?}")
        }
    };

    let provider_health_indicators = startup.provider_health_indicators;
    tracing::info!(
        "Registered {} data source(s)",
        startup.data_source_runtimes.len()
    );

    // Readiness is deliberately critical-only: a slow or unreachable city website
    // must never mark this service unready, delay the frontend start or flap the
    // container healthcheck. The per-data-source and object-storage probes are
    // informational and are reported by `/health/providers` only. The health
    // service itself is built further down, once both storages exist, because
    // they contribute informational indicators too.
    let critical_indicators: Vec<Arc<dyn ServiceHealthIndicator>> =
        vec![Arc::new(PostgresHealthCheck::new(pool.clone()))];
    // Assets: S3-compatible object storage (Garage) + metadata repository +
    // service. The bucket is created and the built-in images synced idempotently
    // at startup, before any station import (which may set image links).
    let asset_storage = Arc::new(
        S3AssetStorage::with_runtime(configuration.asset_storage(), runtime_handle.clone())
            .unwrap_or_else(|error| panic!("Failed to initialize S3 asset storage: {error:?}")),
    );
    let asset_repository = Arc::new(PostgresAssetRepository::new(&pool));
    let asset_service = Arc::new(AssetService::new(
        asset_repository.clone(),
        asset_storage.clone(),
    ));
    // A storage outage must not abort startup: reads keep being served, the write
    // path retries the bucket creation lazily and `/health/providers` reports the
    // storage as down until Garage recovers.
    if let Err(error) = asset_storage.ensure_bucket() {
        tracing::error!("Object storage bucket is not usable yet: {error:?}");
    }
    if let Err(error) = asset_service.sync_builtin_images(&builtin_images()) {
        tracing::error!("Failed to sync the built-in images: {error:?}");
    }

    // Data import + scheduled data-source update service.
    let data_import_service = Arc::new(
        DataImportService::new(
            counting_station_repo.clone(),
            channel_repo.clone(),
            measurement_repo.clone(),
        )
        .with_asset_service(asset_service.clone()),
    );

    // Per-data-source analytics backing the BFF data-sources pages. It owns the
    // stored aggregates (read model) and is both the page's reader and the
    // import job's preload hook, so it is built before the job.
    let data_source_analytics_service = Arc::new(DataSourceAnalyticsService::new(
        data_source_repo.clone(),
        counting_station_repo.clone(),
        channel_repo.clone(),
        measurement_repo.clone(),
        import_run_repo.clone(),
        provider_message_repo.clone(),
        Arc::new(PostgresDataSourceAnalyticsRepository::new(&pool)),
    ));

    let data_source_update_service = Arc::new(
        DataSourceUpdateService::new(
            job_repo.clone(),
            data_source_repo.clone(),
            import_run_repo.clone(),
            data_import_service,
            configuration.clone(),
            startup.data_source_runtimes,
            instance_id,
        )
        .with_provider_message_store(provider_message_repo.clone())
        .with_read_model(data_source_analytics_service.clone()),
    );

    // All station analytics backing the BFF read endpoints (sidebar/search
    // summaries, the global summary, the overview page, the detail graphs and
    // the aggregated station-summary page).
    let station_analytics_service = Arc::new(StationAnalyticsService::new(
        counting_station_repo.clone(),
        channel_repo.clone(),
        measurement_repo.clone(),
        job_repo.clone(),
        data_source_repo.clone(),
    ));

    // Scheduled cleanup of orphaned objects in the asset storage bucket.
    let asset_cleanup_service = Arc::new(AssetCleanupService::new(
        job_repo.clone(),
        asset_repository.clone(),
        asset_storage.clone(),
        configuration.clone(),
        instance_id,
    ));

    // Scheduled refresh of the self-hosted basemap (see the `[maps]` config).
    // The build swaps the archive in atomically, so the app stays online.
    let tiles_update_service = Arc::new(TilesUpdateService::new(
        job_repo.clone(),
        tiles_init.clone(),
        configuration.clone(),
        instance_id,
    ));

    // Scheduled maintenance of the hourly/daily measurement rollups backing the
    // station analytics read model (see MeasurementRollupService).
    let measurement_rollup_service = Arc::new(MeasurementRollupService::new(
        job_repo.clone(),
        measurement_repo.clone(),
        configuration.clone(),
        instance_id,
    ));

    // OpenData: a dedicated bucket on the same Garage server holds the immutable
    // measurement files (separate from the image bucket so the asset-cleanup job
    // never touches them). The registry is the append-only state; the daily
    // export job publishes missing global + per-station daily/monthly files.
    // The opendata storage config has the same shape as the asset one; build an
    // `AssetStorageConfiguration` for the shared S3 adapter.
    let opendata_storage_config = {
        let config = configuration.opendata_storage();
        AssetStorageConfiguration::new(
            config.endpoint().to_string(),
            config.access_key().to_string(),
            config.secret_key().to_string(),
            config.bucket().to_string(),
            config.region().to_string(),
        )
        .expect("the configured opendata storage is valid")
    };
    let opendata_storage = Arc::new(
        S3AssetStorage::with_runtime(&opendata_storage_config, runtime_handle.clone())
            .unwrap_or_else(|error| {
                panic!("Failed to initialize OpenData object storage: {error:?}")
            }),
    );
    if let Err(error) = opendata_storage.ensure_bucket() {
        tracing::error!("OpenData storage bucket is not usable yet: {error:?}");
    }
    let opendata_file_repo = Arc::new(PostgresOpenDataFileRepository::new(&pool));
    let opendata_measurement_reader = Arc::new(PostgresOpenDataMeasurementReader::new(&pool));
    let opendata_file_generator = Arc::new(OpendataFileGenerator);
    let opendata_service = Arc::new(OpenDataService::new(opendata_file_repo.clone()));
    let opendata_export_service = Arc::new(OpenDataExportService::new(
        job_repo.clone(),
        opendata_file_repo.clone(),
        opendata_measurement_reader,
        opendata_file_generator,
        opendata_storage.clone(),
        counting_station_repo.clone(),
        configuration.clone(),
        instance_id,
    ));

    // Periodic watcher that reconciles stale/cancelled jobs via their
    // heartbeats (see JobReconciliationService); spawned alongside the cron
    // schedulers when scheduled jobs are enabled.
    let job_reconciliation_service = Arc::new(JobReconciliationService::new(
        job_repo.clone(),
        import_run_repo.clone(),
        configuration.clone(),
    ));

    let counting_station_service = Arc::new(CountingStationService::new(counting_station_repo));
    let channel_service = Arc::new(ChannelService::new(channel_repo));
    let measurement_service = Arc::new(MeasurementService::new(measurement_repo));
    let job_service = Arc::new(JobService::new(job_repo));
    let provider_message_service = Arc::new(ProviderMessageService::new(
        provider_message_repo.clone(),
        data_source_repo.clone(),
    ));
    let data_source_service = Arc::new(DataSourceService::new(data_source_repo));

    // Informational reachability for `/health/providers`: the configured
    // providers plus both object storages. None of these gate readiness.
    let mut informational_indicators: Vec<Arc<dyn ServiceHealthIndicator>> =
        provider_health_indicators;
    informational_indicators.push(Arc::new(AssetStorageHealth::new(
        "asset_storage",
        asset_storage.clone(),
    )));
    informational_indicators.push(Arc::new(AssetStorageHealth::new(
        "opendata_storage",
        opendata_storage.clone(),
    )));
    let health_service = Arc::new(HealthService::new(
        critical_indicators,
        informational_indicators,
    ));
    // The informational report is cached (TTL) so a dashboard polling
    // `/health/providers` does not probe every provider on each request; the
    // critical readiness set is always evaluated live.
    let provider_health = Arc::new(ProviderHealthCache::with_default_ttl(
        health_service.clone(),
    ));

    // Database storage footprint for the header info dialog: read from the
    // Postgres catalogs and reused for a short TTL (sizes move slowly).
    let database_storage_service = Arc::new(DatabaseStorageService::with_default_ttl(Arc::new(
        PostgresDatabaseStorageRepository::new(&pool),
    )));

    // HTTP policy: the admin token (absent => the mutating routes do not exist)
    // and the global concurrency limit that bounds queued blocking work.
    let rest_config = RestApiConfig::new(
        configuration.admin_token().map(Arc::from),
        configuration.http_max_concurrent_requests(),
    );
    tracing::info!(
        "HTTP capacity: max_concurrent_requests={} database_pool_max_size={}",
        rest_config.max_concurrent_requests(),
        configuration.database_pool().max_size()
    );
    if rest_config.admin_token().is_none() {
        tracing::warn!(
            "admin_token is not configured: the data-mutating /api/v1 routes are disabled"
        );
    }

    // Initialize driving REST API adapter. The collaborators are bundled once,
    // with named fields: a new capability is a compile error here, not a
    // positional argument that silently shifts into the wrong slot.
    let rest_services = RestServices {
        counting_station_service,
        channel_service,
        measurement_service,
        data_source_service,
        job_service,
        health_service,
        database_storage_service,
        provider_health,
        persistent_state_service,
        provider_message_service,
        station_analytics_service,
        data_source_analytics_service,
        asset_service,
        asset_storage,
        opendata_service,
        opendata_storage,
        maintenance_status,
    };
    Composition {
        services: rest_services,
        config: rest_config,
        data_source_update_service,
        asset_cleanup_service,
        tiles_update_service,
        opendata_export_service,
        measurement_rollup_service,
        job_reconciliation_service,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::asset_service::DEFAULT_IMAGE_OBJECT_KEY;

    #[test]
    fn content_type_for_known_extensions() {
        assert_eq!(content_type_for("svg"), Some("image/svg+xml"));
        assert_eq!(content_type_for("SVG"), Some("image/svg+xml"));
        assert_eq!(content_type_for("png"), Some("image/png"));
        assert_eq!(content_type_for("jpg"), Some("image/jpeg"));
        assert_eq!(content_type_for("jpeg"), Some("image/jpeg"));
        assert_eq!(content_type_for("gif"), Some("image/gif"));
        assert_eq!(content_type_for("webp"), Some("image/webp"));
    }

    #[test]
    fn content_type_for_unknown_or_missing_extension() {
        assert_eq!(content_type_for("md"), None);
        assert_eq!(content_type_for(""), None);
    }

    #[test]
    fn detects_the_tiles_subcommand() {
        let args = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };

        assert!(is_tiles_subcommand(&args(&["bike_counter", "tiles"])));
        assert!(!is_tiles_subcommand(&args(&["bike_counter"])));
        assert!(!is_tiles_subcommand(&args(&["bike_counter", "serve"])));
    }

    #[test]
    fn tracing_env_filter_builds_from_the_environment() {
        // Exercises the RUST_LOG-override / `info`-fallback construction used by
        // `init_tracing` without installing a global subscriber (that is
        // `main`'s job and can only happen once per process).
        let filter = tracing_env_filter();
        let _ = filter.max_level_hint();
    }

    #[tokio::test]
    async fn a_window_that_cannot_finish_is_never_published() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt;

        let maintenance = Arc::new(
            MaintenanceService::plan(vec![CONNECT_STEP.to_string()]).expect("a unique plan"),
        );
        // The only step is still pending, so `finish` rejects.
        let gate = BootstrapGate::new(maintenance.clone());
        let router = gate.router();

        let error = finish_window_and_publish(&gate, &maintenance, Router::new())
            .expect_err("an unfinished window cannot be closed");
        assert!(error.contains("maintenance window"), "{error}");

        // Nothing was published: the gate keeps answering 503 instead of
        // serving data routes behind a window that never closed.
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/counting-stations")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn a_finished_window_publishes_the_real_router() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use axum::routing::get;
        use tower::ServiceExt;

        let maintenance = Arc::new(
            MaintenanceService::plan(vec![CONNECT_STEP.to_string()]).expect("a unique plan"),
        );
        maintenance.begin_step(CONNECT_STEP).unwrap();
        maintenance.complete_step(CONNECT_STEP).unwrap();
        let gate = BootstrapGate::new(maintenance.clone());
        let router = gate.router();

        finish_window_and_publish(
            &gate,
            &maintenance,
            Router::new().route("/api/v1/counting-stations", get(|| async { "ok" })),
        )
        .expect("a finished window publishes the router");

        assert!(!maintenance.current().active);
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/counting-stations")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn builtin_images_mirror_the_assets_folder() {
        let images = builtin_images();

        // The plain bike icon (station default) is present with the right key.
        let default = images
            .iter()
            .find(|image| image.object_key.0 == DEFAULT_IMAGE_OBJECT_KEY)
            .expect("the station-default bike icon is a builtin");
        assert_eq!(default.content_type.0, "image/svg+xml");

        // The white-circle brand icon lives only in the frontend now.
        assert!(
            !images
                .iter()
                .any(|image| image.object_key.0 == "builtin/bike-icon-white-circle.svg")
        );

        // Deterministic order (sorted by object key).
        assert!(
            images
                .windows(2)
                .all(|w| w[0].object_key.0 <= w[1].object_key.0)
        );
    }
}
