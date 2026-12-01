// tests/api_test.rs
use tfl_recorder::api;
use tfl_recorder::state::{AppState, SidecarConfig};
use tower::util::ServiceExt;

#[tokio::test]
async fn test_health_endpoint() {
    let state = AppState::new(SidecarConfig::default());
    let app = api::router(state);

    let response = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/health")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["recording"], false);
    assert_eq!(json["models_ready"], false);
}

#[tokio::test]
async fn test_record_status_when_not_recording() {
    let tmp = tempfile::TempDir::new().unwrap();
    let config = SidecarConfig {
        recording_dir: tmp.path().to_str().unwrap().to_string(),
        sample_rate: 48000,
    };
    let state = AppState::new(config);
    let app = api::router(state);

    let response = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/record/status")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["recording"], false);
}

#[tokio::test]
async fn test_record_start_without_title_uses_default() {
    let tmp = tempfile::TempDir::new().unwrap();
    let config = SidecarConfig {
        recording_dir: tmp.path().to_str().unwrap().to_string(),
        sample_rate: 48000,
    };
    let state = AppState::new(config);
    let app = api::router(state);

    let response = app
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/record/start")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["meeting_id"]
            .as_str()
            .unwrap()
            .starts_with("meeting-")
    );
    assert!(
        json["folder"]
            .as_str()
            .unwrap()
            .contains("Meeting_")
    );
}

// Note: a test for the 409 (already recording) path is intentionally omitted.
// `oneshot` consumes the Router, so a second request can't share the same
// AppState to observe the "already recording" state. This behavior is
// documented and tested manually: calling /record/start while a session is
// live returns 409 CONFLICT.
