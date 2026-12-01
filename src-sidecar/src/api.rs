use axum::{extract::State, routing::get, Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::state::AppState;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .with_state(state)
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let recording = state.recording.read().await;
    Json(json!({
        "status": "ok",
        "recording": recording.is_some(),
        "models_ready": false  // Phase 2 will set this based on Parakeet load
    }))
}