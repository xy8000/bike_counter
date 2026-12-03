//! Readiness-gate tests: the 503 contract on data routes, the always-answerable
//! maintenance/health routes, and the bootstrap gate that serves requests before
//! the real router exists.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::get;
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use crate::adapter::driving::rest::maintenance::{BootstrapGate, MAINTENANCE_PATH};
use crate::adapter::driving::rest::tests::TestApp;
use crate::core::application::maintenance_service::MaintenanceService;
use crate::core::domain::error::DomainError;
use crate::core::domain::maintenance::{MigrationObserver, MigrationRunner};

/// A window with `connect` done and one migration running.
fn active_window() -> Arc<MaintenanceService> {
    let service = Arc::new(
        MaintenanceService::plan(vec![
            "connect".to_string(),
            "V33__measurements_id_bigint".to_string(),
        ])
        .expect("a unique plan"),
    );
    service.begin_step("connect").unwrap();
    service.complete_step("connect").unwrap();
    service.begin_step("V33__measurements_id_bigint").unwrap();
    // One heartbeat: `lastValidatedAt` is only ever written by validate().
    service.validate();
    service
}

#[tokio::test]
async fn a_data_route_answers_503_with_retry_after_while_the_window_is_active() {
    let app = TestApp::with_maintenance(active_window());

    let response = app.send(Method::GET, "/api/v1/counting-stations").await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON body");
    assert_eq!(
        json,
        serde_json::json!({ "maintenance": true, "retryAfterSeconds": 5 })
    );
}

#[tokio::test]
async fn an_unknown_route_is_gated_while_the_window_is_active() {
    let app = TestApp::with_maintenance(active_window());

    let (status, _) = app.get_json("/api/v1/does-not-exist").await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn the_maintenance_endpoint_names_the_running_step_and_its_validation() {
    let app = TestApp::with_maintenance(active_window());

    let (status, body) = app.get_json(MAINTENANCE_PATH).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["active"], true);
    assert!(
        body["startedAt"].is_string(),
        "the window start is reported"
    );
    assert!(
        body["serverTime"].is_string(),
        "the server clock is reported"
    );
    let steps = body["steps"].as_array().expect("a step list");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["name"], "connect");
    assert_eq!(steps[0]["status"], "done");
    assert_eq!(steps[1]["status"], "running");
    assert!(steps[1]["lastValidatedAt"].is_string());
    assert!(steps[1]["finishedAt"].is_null());
}

#[tokio::test]
async fn a_freshly_started_step_reports_no_validation_until_a_heartbeat() {
    let service =
        Arc::new(MaintenanceService::plan(vec!["connect".to_string()]).expect("a unique plan"));
    service.begin_step("connect").unwrap();
    let app = TestApp::with_maintenance(service.clone());

    let (status, body) = app.get_json(MAINTENANCE_PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["steps"][0]["status"], "running");
    assert!(
        body["steps"][0]["lastValidatedAt"].is_null(),
        "starting a step must not claim it was validated: {body}"
    );

    service.validate();
    let (_, body) = app.get_json(MAINTENANCE_PATH).await;
    assert!(body["steps"][0]["lastValidatedAt"].is_string());
}

#[tokio::test]
async fn the_health_routes_are_answered_while_the_window_is_active() {
    let app = TestApp::with_maintenance(active_window());

    // `/health` is public during the window, so the published router must
    // actually register it: a missing alias would flip 200 (gate) to 404 after
    // publish.
    let (health, health_body) = app.get_json("/health").await;
    assert_eq!(health, StatusCode::OK);
    assert_eq!(health_body["status"], "up");

    let (live, live_body) = app.get_json("/health/live").await;
    assert_eq!(live, StatusCode::OK);
    assert_eq!(live_body["status"], "up");

    let (ready, ready_body) = app.get_json("/health/ready").await;
    assert_eq!(ready, StatusCode::OK);
    assert_eq!(ready_body["status"], "ready");
}

#[tokio::test]
async fn an_idle_window_passes_data_routes_and_reports_active_false() {
    let service =
        Arc::new(MaintenanceService::plan(vec!["connect".to_string()]).expect("a unique plan"));
    service.begin_step("connect").unwrap();
    service.complete_step("connect").unwrap();
    service.finish().unwrap();
    let app = TestApp::with_maintenance(service);

    let (status, _) = app.get_json("/api/v1/counting-stations").await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = app.get_json(MAINTENANCE_PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["active"], false);
    assert!(
        body.get("steps").is_none(),
        "the idle payload omits the step list"
    );
}

#[tokio::test]
async fn a_failed_migration_keeps_the_gate_closed_and_reports_the_failed_step() {
    struct FailingRunner;
    impl MigrationRunner for FailingRunner {
        fn pending_steps(&self) -> Result<Vec<String>, DomainError> {
            Ok(vec!["V33__broken".to_string()])
        }
        fn run_pending(
            &self,
            observer: &mut dyn MigrationObserver,
        ) -> Result<Vec<String>, DomainError> {
            observer.step_started("V33__broken", 0);
            let error = DomainError::Database("syntax error at or near ALTER".to_string());
            observer.step_failed("V33__broken", &error);
            Err(error)
        }
    }

    let service = Arc::new(
        MaintenanceService::plan(vec!["connect".to_string(), "V33__broken".to_string()])
            .expect("a unique plan"),
    );
    service.begin_step("connect").unwrap();
    service.complete_step("connect").unwrap();
    assert!(service.run_migrations(&FailingRunner).is_err());

    let app = TestApp::with_maintenance(service);
    let (status, _) = app.get_json("/api/v1/counting-stations").await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "a failed migration must never serve data"
    );

    let (status, body) = app.get_json(MAINTENANCE_PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["active"], true);
    assert_eq!(body["steps"][1]["status"], "failed");
}

#[tokio::test]
async fn the_bootstrap_gate_answers_the_contract_over_tcp() {
    use tokio::net::{TcpListener, TcpStream};

    let gate = BootstrapGate::new(active_window());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, gate.router()).await;
    });

    async fn get(addr: std::net::SocketAddr, path: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .expect("write request");
        let mut response = Vec::new();
        stream
            .read_to_end(&mut response)
            .await
            .expect("read response");
        String::from_utf8_lossy(&response).into_owned()
    }

    let data = get(addr, "/api/v1/counting-stations").await;
    assert!(data.starts_with("HTTP/1.1 503"), "got: {data}");
    assert!(
        data.to_ascii_lowercase().contains("retry-after: 5"),
        "got: {data}"
    );
    assert!(data.contains("\"maintenance\":true"), "got: {data}");
    assert!(data.contains("\"retryAfterSeconds\":5"), "got: {data}");

    let maintenance = get(addr, MAINTENANCE_PATH).await;
    assert!(
        maintenance.starts_with("HTTP/1.1 200"),
        "got: {maintenance}"
    );
    assert!(
        maintenance.contains("\"active\":true"),
        "got: {maintenance}"
    );
    assert!(
        maintenance.contains("\"status\":\"running\""),
        "got: {maintenance}"
    );

    let health = get(addr, "/health").await;
    assert!(health.starts_with("HTTP/1.1 200"), "got: {health}");
    assert!(health.contains("\"status\":\"up\""), "got: {health}");
}

#[tokio::test]
async fn the_bootstrap_gate_serves_requests_before_the_real_router_exists() {
    let service = active_window();
    let gate = BootstrapGate::new(service.clone());
    let router = gate.router();

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/counting-stations")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(MAINTENANCE_PATH)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/health/live")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // Even after the window is finished, the gate stays closed until the real
    // router is published: a finished migration list does not mean the services
    // are built.
    service
        .complete_step("V33__measurements_id_bigint")
        .expect("the running step completes");
    service.finish().unwrap();
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/counting-stations")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

    gate.publish(Router::new().route("/api/v1/counting-stations", get(|| async { "published" })))
        .expect("the router is published once");
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/counting-stations")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}
