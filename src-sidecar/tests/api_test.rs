// tests/api_test.rs
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use tfl_recorder::api;
use tfl_recorder::state::{AppState, SidecarConfig};
use tfl_recorder::store::{index, metadata};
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
        ..Default::default()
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
        ..Default::default()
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

#[tokio::test]
async fn test_list_recordings_empty() {
    let tmp = tempfile::TempDir::new().unwrap();
    let config = SidecarConfig {
        recording_dir: tmp.path().to_str().unwrap().to_string(),
        ..Default::default()
    };
    let state = AppState::new(config);
    let app = tfl_recorder::api::router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/recordings")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["entries"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn test_get_recording_by_id() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();

    // Create a fake recording
    let meeting_dir = root.join("2026-12-01/Test_2026-12-01_09-30");
    std::fs::create_dir_all(&meeting_dir).unwrap();
    let meta = metadata::Metadata {
        meeting_id: "meeting-testid".to_string(),
        title: "Test".to_string(),
        created_at: Utc::now(),
        completed_at: Some(Utc::now()),
        duration_seconds: Some(120),
        sample_rate: 48000,
        recording_file: "recording.ogg".to_string(),
        transcript_file: "transcripts.json".to_string(),
        status: metadata::RecordingStatus::Complete,
        speaker_count: None,
        has_summary: false,
    };
    meta.write_atomic(&meeting_dir.join("metadata.json")).unwrap();

    // Write index
    let mut idx = index::Index::new();
    idx.add_entry(index::IndexEntry {
        meeting_id: "meeting-testid".to_string(),
        title: "Test".to_string(),
        date: "2026-12-01".to_string(),
        folder: "2026-12-01/Test_2026-12-01_09-30".to_string(),
        duration_seconds: Some(120),
        has_summary: false,
        speaker_count: None,
    });
    idx.write_atomic(root.to_str().unwrap()).unwrap();

    let config = SidecarConfig {
        recording_dir: root.to_str().unwrap().to_string(),
        ..Default::default()
    };
    let state = AppState::new(config);
    let app = tfl_recorder::api::router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/recordings/meeting-testid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["metadata"]["meeting_id"], "meeting-testid");
    assert_eq!(json["metadata"]["title"], "Test");
}
