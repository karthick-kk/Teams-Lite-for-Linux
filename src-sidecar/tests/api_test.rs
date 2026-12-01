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