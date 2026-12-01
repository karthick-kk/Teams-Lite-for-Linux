//! HTTP API routes.
//!
//! Recording start/stop handlers offload to `spawn_blocking` because
//! [`RecordingSession`] is `!Send` (it owns a `cpal::Stream` and a
//! `std::thread::JoinHandle`) and must only be touched from a blocking
//! context that owns the `Mutex` guard.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tokio::task::spawn_blocking;

use crate::recording::RecordingSession;
use crate::state::AppState;
use crate::store::index;
use crate::store::metadata::{self, Metadata, RecordingStatus};

/// Request body for `POST /record/start`.
#[derive(Deserialize)]
pub struct RecordStartRequest {
    #[serde(default)]
    pub title: Option<String>,
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/record/start", post(record_start))
        .route("/record/stop", post(record_stop))
        .route("/record/status", get(record_status))
        .route("/recordings", get(list_recordings))
        .route("/recordings/{id}", get(get_recording).delete(delete_recording))
        .with_state(state)
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let recording = state.recording.lock().unwrap().is_some();
    Json(json!({
        "status": "ok",
        "recording": recording,
        "models_ready": false // Phase 2 will set this based on Parakeet load
    }))
}

async fn record_start(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RecordStartRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let title = req.title.unwrap_or_else(|| {
        let now = chrono::Utc::now();
        format!("Meeting {}", now.format("%Y-%m-%d_%H-%M-%S"))
    });

    // Reject if a session is already live.
    {
        let guard = state.recording.lock().unwrap();
        if guard.is_some() {
            return Err((StatusCode::CONFLICT, "Already recording".to_string()));
        }
    }

    let config = state.config.clone();
    let state_clone = state.clone();

    let result = spawn_blocking(move || {
        let (session, warnings) =
            RecordingSession::start(&title, &config).map_err(|e| {
                (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            })?;

        let meeting_id = session.meeting_id().to_string();
        let folder = session.folder_path().to_string_lossy().to_string();
        let started_at = session.started_at();

        // Write initial metadata so the recording is discoverable even before
        // it finalizes (crash recovery + status queries).
        let meta = Metadata {
            meeting_id: meeting_id.clone(),
            title: title.clone(),
            created_at: started_at,
            completed_at: None,
            duration_seconds: None,
            sample_rate: config.sample_rate,
            recording_file: "recording.ogg".to_string(),
            transcript_file: "transcripts.json".to_string(),
            status: RecordingStatus::Recording,
            speaker_count: None,
            has_summary: false,
        };
        meta.write_atomic(&Path::new(&folder).join("metadata.json"))
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        // Store the live session in shared state.
        *state_clone.recording.lock().unwrap() = Some(session);

        Ok::<_, (StatusCode, String)>(json!({
            "meeting_id": meeting_id,
            "folder": folder,
            "warnings": warnings,
        }))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    Ok(Json(result))
}

async fn record_stop(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let config = state.config.clone();
    let state_clone = state.clone();

    let result = spawn_blocking(move || {
        let session = state_clone
            .recording
            .lock()
            .unwrap()
            .take()
            .ok_or((StatusCode::CONFLICT, "Not recording".to_string()))?;

        let (meeting_id, folder, duration) = session
            .stop(&config)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        Ok::<_, (StatusCode, String)>(json!({
            "meeting_id": meeting_id,
            "folder": folder.to_string_lossy(),
            "duration_seconds": duration,
        }))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    Ok(Json(result))
}

async fn record_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let guard = state.recording.lock().unwrap();
    match &*guard {
        Some(session) => {
            let elapsed = (chrono::Utc::now() - session.started_at()).num_seconds();
            Json(json!({
                "recording": true,
                "started_at": session.started_at().to_rfc3339(),
                "elapsed_seconds": elapsed,
                "meeting_id": session.meeting_id(),
            }))
        }
        None => Json(json!({"recording": false})),
    }
}

async fn list_recordings(State(state): State<Arc<AppState>>) -> Result<Json<Value>, (StatusCode, String)> {
    let root = state.config.recording_dir.clone();
    let idx = spawn_blocking(move || index::Index::load(&root))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"entries": idx.entries()})))
}

async fn get_recording(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let root = state.config.recording_dir.clone();
    let id_clone = id.clone();

    let result = spawn_blocking(move || {
        let idx = index::Index::load(&root)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let entry = idx.entries().iter().find(|e| e.meeting_id == id_clone)
            .ok_or((StatusCode::NOT_FOUND, "Recording not found".to_string()))?;

        let meta_path = std::path::PathBuf::from(&root)
            .join(&entry.folder)
            .join("metadata.json");
        let meta = metadata::Metadata::read(&meta_path)
            .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;

        // Transcript is empty in Phase 1
        Ok::<_, (StatusCode, String)>(json!({
            "metadata": meta,
            "transcript": [],
        }))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    Ok(Json(result))
}

async fn delete_recording(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let root = state.config.recording_dir.clone();

    let result = spawn_blocking(move || {
        let mut idx = index::Index::load(&root)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let entry = idx.entries().iter().find(|e| e.meeting_id == id)
            .ok_or((StatusCode::NOT_FOUND, "Recording not found".to_string()))?;

        let folder_path = std::path::PathBuf::from(&root).join(&entry.folder);
        if folder_path.exists() {
            std::fs::remove_dir_all(&folder_path)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }

        idx.remove_entry(&id);
        idx.write_atomic(&root)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        Ok::<_, (StatusCode, String)>(json!({"deleted": id}))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    Ok(Json(result))
}
