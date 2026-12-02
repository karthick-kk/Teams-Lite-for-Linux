//! HTTP API routes.
//!
//! Recording start/stop handlers offload to `spawn_blocking` because
//! [`RecordingSession`] is `!Send` (it owns a `cpal::Stream` and a
//! `std::thread::JoinHandle`) and must only be touched from a blocking
//! context that owns the `Mutex` guard.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tokio::task::spawn_blocking;
use tower_http::cors::CorsLayer;

use crate::asr::vad::{ensure_vad_model, VadProcessor};
use crate::asr::worker;
use crate::recording::RecordingSession;
use crate::state::AppState;
use crate::store::index;
use crate::store::metadata::{self, Metadata, RecordingStatus};
use crate::store::paths;
use crate::transcript::TranscriptStore;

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
        .route("/transcript", get(transcript_sse_handler))
        .layer(CorsLayer::very_permissive())
        .with_state(state)
}

/// SSE handler for `GET /transcript`.
///
/// If a recording is live and has a transcript store, streams the snapshot
/// then live `segment` events. Returns 204 No Content when no recording is
/// active so clients can distinguish "no transcript yet" from an error.
async fn transcript_sse_handler(
    State(state): State<Arc<AppState>>,
) -> axum::response::Response {
    let store = state.transcript_store.lock().unwrap().clone();
    match store {
        Some(store) => crate::sse::transcript_sse(store).await.into_response(),
        None => axum::response::Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(axum::body::Body::empty())
            .unwrap(),
    }
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let recording = state.recording.lock().unwrap().is_some();
    let models_ready = state.is_models_ready();
    Json(json!({
        "status": "ok",
        "recording": recording,
        "models_ready": models_ready,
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
        // Prepare the ASR worker *before* starting the session, so the mixed
        // audio tap can be wired into the pipeline thread immediately. The ASR
        // sender is passed into `RecordingSession::start`, which hands it to
        // the pipeline thread.
        //
        // We compute the meeting folder here (mirrors `start`'s logic) so the
        // transcript path is known before the session exists.
        let started_at = chrono::Utc::now();
        let folder = paths::meeting_folder(&config.recording_dir, &title, started_at);

        let asr_sender = if state_clone.is_models_ready() {
            let transcript_path = Path::new(&folder).join("transcripts.json");
            let store = Arc::new(TranscriptStore::new(64));
            *state_clone.transcript_store.lock().unwrap() = Some(store.clone());

            // Clone the shared model Arc rather than taking it by value — the
            // worker shares the model across recordings.
            let model_guard = state_clone.asr_model.lock().unwrap();
            if let Some(ref model) = *model_guard {
                let model = model.clone();
                drop(model_guard); // release before potentially slow VAD init
                match ensure_vad_model(&std::path::PathBuf::from(&config.model_cache_dir)) {
                    Ok(vad_path) => match VadProcessor::new(&vad_path) {
                        Ok(vad) => {
                            let tx = worker::spawn(model, vad, store, transcript_path);
                            Some(tx)
                        }
                        Err(e) => {
                            tracing::warn!("VAD init failed, ASR disabled: {}", e);
                            None
                        }
                    },
                    Err(e) => {
                        tracing::warn!("VAD model unavailable, ASR disabled: {}", e);
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        let (session, warnings) =
            RecordingSession::start(&title, &config, started_at, asr_sender).map_err(|e| {
                // If start failed after the ASR worker was spawned, clear the
                // transcript store so the SSE endpoint doesn't serve a stale
                // store for a recording that never started.
                *state_clone.transcript_store.lock().unwrap() = None;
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

        // The session was dropped (and with it the asr_sender, which ends the
        // ASR worker thread). Clear the transcript store so the SSE endpoint
        // returns 204 while idle. The persisted transcripts.json remains on disk.
        *state_clone.transcript_store.lock().unwrap() = None;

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

        // Read the persisted transcript. `TranscriptStore::load` returns
        // Ok(vec![]) for a missing/corrupt file, so Phase 1 recordings without
        // a transcript degrade to an empty array.
        let transcript = TranscriptStore::load(
            &std::path::PathBuf::from(&root)
                .join(&entry.folder)
                .join("transcripts.json"),
        )
        .unwrap_or_default();

        Ok::<_, (StatusCode, String)>(json!({
            "metadata": meta,
            "transcript": transcript,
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
