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
use crate::state::{AppState, DiarizeStatus, ModelDownloadStatus, SidecarConfig};
use crate::store::index;
use crate::store::metadata::{self, Metadata, RecordingStatus};
use crate::store::paths;
use crate::transcript::{TranscriptSegment, TranscriptStore};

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
        .route("/recordings/{id}/summarize", post(summarize_recording))
        .route("/settings/llm", get(get_llm_settings).post(update_llm_settings))
        .route("/settings/llm/test", post(test_llm_connection))
        .route("/models/download", post(download_models))
        .route("/models/status", get(models_status))
        .route("/transcript", get(transcript_sse_handler))
        .route("/transcript.json", get(transcript_json_handler))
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

/// Handler for `GET /transcript.json`.
///
/// Returns the full transcript as plain JSON (`{"segments":[...]}`). Used by
/// the in-page overlay via the cefQuery IPC bridge, which cannot stream SSE.
/// Returns 204 when no recording is active, mirroring the SSE handler.
async fn transcript_json_handler(
    State(state): State<Arc<AppState>>,
) -> axum::response::Response {
    let store = state.transcript_store.lock().unwrap().clone();
    match store {
        Some(store) => {
            let segments = store.snapshot();
            let body = serde_json::to_string(&serde_json::json!({ "segments": segments }))
                .unwrap_or_else(|_| "{\"segments\":[]}".to_string());
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", "application/json")
                .body(axum::body::Body::from(body))
                .unwrap()
        }
        None => axum::response::Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(axum::body::Body::empty())
            .unwrap(),
    }
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let recording = state.recording.lock().unwrap().is_some();
    let models_ready = state.is_models_ready();
    let model_status = state.model_download_status.lock().unwrap().clone();
    Json(json!({
        "status": "ok",
        "recording": recording,
        "models_ready": models_ready,
        "model_status": model_status,
    }))
}

/// Handler for `GET /models/status`.
///
/// Returns the current Parakeet model download status. Polled by the pill UI
/// every 2s alongside `/record/status` to show download progress.
async fn models_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let status = state.model_download_status.lock().unwrap().clone();
    let models_ready = state.is_models_ready();
    Json(json!({
        "models_ready": models_ready,
        "download_status": status,
    }))
}

/// Handler for `POST /models/download`.
///
/// Triggers Parakeet model download in the background (spawn_blocking). Returns
/// 200 immediately; the pill polls `/models/status` for progress. Returns 409
/// if a download is already in progress.
async fn download_models(State(state): State<Arc<AppState>>) -> Result<Json<Value>, (StatusCode, String)> {
    // Check if already downloading.
    {
        let status = state.model_download_status.lock().unwrap();
        if matches!(*status, ModelDownloadStatus::Downloading { .. }) {
            return Err((StatusCode::CONFLICT, "Download already in progress".to_string()));
        }
    }

    // Mark as downloading.
    *state.model_download_status.lock().unwrap() = ModelDownloadStatus::Downloading {
        current_file: "starting".to_string(),
        downloaded_bytes: 0,
        total_bytes: 0,
    };

    let state_clone = state.clone();
    spawn_blocking(move || {
        let model_dir = std::path::PathBuf::from(&state_clone.config.parakeet_models_dir);

        let result = crate::asr::model::ensure_parakeet_model(&model_dir, |file, dl, total| {
            *state_clone.model_download_status.lock().unwrap() = ModelDownloadStatus::Downloading {
                current_file: file.to_string(),
                downloaded_bytes: dl,
                total_bytes: total,
            };
        });

        match result {
            Ok(dir) => {
                tracing::info!("Parakeet model downloaded to {}, loading...", dir.display());
                match crate::asr::model::ParakeetModel::load(&dir) {
                    Ok(model) => {
                        *state_clone.asr_model.lock().unwrap() =
                            Some(std::sync::Arc::new(std::sync::Mutex::new(model)));
                        state_clone
                            .models_ready
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                        *state_clone.model_download_status.lock().unwrap() =
                            ModelDownloadStatus::Completed;
                        tracing::info!("Parakeet model loaded after download");
                    }
                    Err(e) => {
                        *state_clone.model_download_status.lock().unwrap() =
                            ModelDownloadStatus::Failed(format!("Model load failed: {}", e));
                        tracing::warn!("Parakeet model load failed after download: {}", e);
                    }
                }
            }
            Err(e) => {
                *state_clone.model_download_status.lock().unwrap() =
                    ModelDownloadStatus::Failed(format!("Download failed: {}", e));
                tracing::warn!("Parakeet model download failed: {}", e);
            }
        }
    });

    Ok(Json(json!({ "status": "downloading" })))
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

        // Determine if diarization should run.
        let should_diarize = config.speaker_identification && state_clone.is_diarize_ready();

        if should_diarize {
            // Keep the transcript store alive during diarization so the
            // overlay can receive updated segments via SSE.
            // Set status to Processing.
            *state_clone.diarize_status.lock().unwrap() =
                crate::state::DiarizeStatus::Processing;
            *state_clone.diarize_speaker_count.lock().unwrap() = None;

            let state_for_diarize = state_clone.clone();
            let config_for_diarize = config.clone();
            let folder_clone = folder.clone();
            let meeting_id_clone = meeting_id.clone();

            // Spawn diarization as a separate blocking task (fire-and-forget).
            // The HTTP response returns immediately.
            tokio::task::spawn_blocking(move || {
                run_diarization(state_for_diarize, config_for_diarize, &folder_clone, &meeting_id_clone);
            });
        } else {
            // Clear the transcript store immediately (no diarization).
            *state_clone.transcript_store.lock().unwrap() = None;
        }

        Ok::<_, (StatusCode, String)>(json!({
            "meeting_id": meeting_id,
            "folder": folder.to_string_lossy(),
            "duration_seconds": duration,
            "diarizing": should_diarize,
        }))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    Ok(Json(result))
}

/// Run diarization on a completed recording.
///
/// This function runs in a `spawn_blocking` context. It:
/// 1. Decodes recording.ogg → 16kHz PCM
/// 2. Runs the diarizer
/// 3. Maps speaker labels to transcript segments by timestamp overlap
/// 4. Calls TranscriptStore::update_speakers to persist + broadcast
/// 5. Updates metadata.json with speaker_count
/// 6. Clears the transcript store
fn run_diarization(
    state: Arc<AppState>,
    config: SidecarConfig,
    folder: &Path,
    _meeting_id: &str,
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // 1. Decode recording.ogg → 16kHz PCM.
        let ogg_path = folder.join("recording.ogg");
        let samples = match crate::diarize::decode::decode_ogg_to_pcm(&ogg_path) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("Diarization: OGG decode failed: {}", e);
                return;
            }
        };

        if samples.is_empty() {
            tracing::info!("Diarization: no audio samples, skipping");
            return;
        }

        // 2. Run the diarizer.
        let diarizer = {
            let guard = state.diarize_model.lock().unwrap();
            match guard.clone() {
                Some(d) => d,
                None => {
                    tracing::warn!("Diarization: model not available");
                    return;
                }
            }
        };

        let speaker_segments = match diarizer.diarize(&samples, 16000) {
            Ok(segs) => segs,
            Err(e) => {
                tracing::warn!("Diarization failed: {}", e);
                return;
            }
        };

        if speaker_segments.is_empty() {
            tracing::info!("Diarization: no speakers detected");
            // Still clear the store.
            *state.diarize_status.lock().unwrap() =
                crate::state::DiarizeStatus::Complete;
            *state.transcript_store.lock().unwrap() = None;
            return;
        }

        // 3. Map speaker labels to transcript segments by timestamp overlap.
        let transcript_path = folder.join("transcripts.json");
        let transcript_segments = TranscriptStore::load(&transcript_path).unwrap_or_default();

        let assignments = map_speakers_to_transcripts(&speaker_segments, &transcript_segments);

        // 4. Update transcripts.
        if let Some(store) = state.transcript_store.lock().unwrap().clone() {
            if let Err(e) = store.update_speakers(&assignments, &transcript_path) {
                tracing::warn!("Diarization: failed to update transcripts: {}", e);
            }
        }

        // 5. Update metadata.json with speaker_count.
        let speaker_count = speaker_segments
            .iter()
            .map(|s| s.speaker)
            .max()
            .map(|m| m as u32 + 1)
            .unwrap_or(0);

        // Store speaker count for the overlay to display.
        *state.diarize_speaker_count.lock().unwrap() = Some(speaker_count);

        let meta_path = folder.join("metadata.json");
        if let Ok(mut meta) = crate::store::metadata::Metadata::read(&meta_path) {
            meta.speaker_count = Some(speaker_count);
            let _ = meta.write_atomic(&meta_path);
        }

        // Update index too.
        if let Ok(mut idx) = crate::store::index::Index::load(&config.recording_dir) {
            for entry in idx.entries.iter_mut() {
                if folder.to_string_lossy().ends_with(&entry.folder) {
                    entry.speaker_count = Some(speaker_count);
                }
            }
            let _ = idx.write_atomic(&config.recording_dir);
        }

        tracing::info!(
            "Diarization complete: {} speaker(s), {} assignments",
            speaker_count,
            assignments.len()
        );
    }));

    if result.is_err() {
        tracing::error!("Diarization panicked");
    }

    // 6. Clear the transcript store and set status to Complete.
    *state.diarize_status.lock().unwrap() = crate::state::DiarizeStatus::Complete;
    *state.transcript_store.lock().unwrap() = None;
}

/// Map speaker segments to transcript segments by timestamp overlap.
///
/// For each transcript segment, find the speaker segment with the longest
/// time overlap and assign that speaker's label.
fn map_speakers_to_transcripts(
    speaker_segments: &[crate::diarize::SpeakerSegment],
    transcript_segments: &[TranscriptSegment],
) -> Vec<(usize, String)> {
    transcript_segments
        .iter()
        .filter_map(|ts| {
            // Find the speaker segment with the longest overlap.
            let mut best_speaker: Option<usize> = None;
            let mut best_overlap = 0.0f32;

            for ss in speaker_segments {
                let overlap = (ts.end.min(ss.end) - ts.start.max(ss.start)).max(0.0);
                if overlap > best_overlap {
                    best_overlap = overlap;
                    best_speaker = Some(ss.speaker);
                }
            }

            best_speaker.map(|sp| {
                (ts.id, format!("speaker_{:02}", sp))
            })
        })
        .collect()
}

async fn record_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let guard = state.recording.lock().unwrap();
    let diarize_status = state.diarize_status.lock().unwrap().clone();
    let speaker_count = *state.diarize_speaker_count.lock().unwrap();
    match &*guard {
        Some(session) => {
            let elapsed = (chrono::Utc::now() - session.started_at()).num_seconds();
            Json(json!({
                "recording": true,
                "started_at": session.started_at().to_rfc3339(),
                "elapsed_seconds": elapsed,
                "meeting_id": session.meeting_id(),
                "diarizing": matches!(diarize_status, DiarizeStatus::Processing),
                "speaker_count": speaker_count,
            }))
        }
        None => {
            // Check diarization status even when not recording.
            let diarizing = matches!(diarize_status, DiarizeStatus::Processing);
            Json(json!({
                "recording": false,
                "diarizing": diarizing,
                "speaker_count": speaker_count,
            }))
        }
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

        // Read the summary if it exists.
        let summary_path = std::path::PathBuf::from(&root)
            .join(&entry.folder)
            .join("summary.md");
        let summary = if summary_path.exists() {
            std::fs::read_to_string(&summary_path).unwrap_or_default()
        } else {
            String::new()
        };

        Ok::<_, (StatusCode, String)>(json!({
            "metadata": meta,
            "transcript": transcript,
            "summary": summary,
        }))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    Ok(Json(result))
}

/// `POST /recordings/{id}/summarize` — generate (or regenerate) a summary.
///
/// Reads the persisted transcript, flattens it to timestamped text, calls the
/// LLM, and writes `summary.md` next to the recording. Updates
/// `metadata.json.has_summary` and `index.json`.
async fn summarize_recording(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let llm = state.llm.lock().unwrap().clone();
    if !llm.is_enabled() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Summarization not configured (set LLM endpoint and model in Settings)".to_string(),
        ));
    }

    let root = state.config.recording_dir.clone();
    let endpoint = llm.endpoint.clone();
    let api_key = llm.api_key.clone();
    let model = llm.model.clone();
    let id_clone = id.clone();

    let result = spawn_blocking(move || {
        let idx = index::Index::load(&root)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let entry = idx.entries().iter().find(|e| e.meeting_id == id_clone)
            .ok_or((StatusCode::NOT_FOUND, "Recording not found".to_string()))?;

        let folder = std::path::PathBuf::from(&root).join(&entry.folder);
        let transcript_path = folder.join("transcripts.json");
        let summary_path = folder.join("summary.md");

        let transcript = TranscriptStore::load(&transcript_path).unwrap_or_default();
        if transcript.is_empty() {
            return Err((StatusCode::CONFLICT, "No transcript to summarize".to_string()));
        }

        let transcript_text = crate::summary::flatten_transcript(&transcript);

        // Call the LLM (blocking — we're inside spawn_blocking).
        let rt = tokio::runtime::Handle::current();
        let markdown = rt.block_on(crate::summary::generate(
            &endpoint, &api_key, &model, &transcript_text,
        )).map_err(|e| (StatusCode::BAD_GATEWAY, e))?;

        // Write summary.md atomically.
        let tmp = summary_path.with_extension("md.tmp");
        std::fs::write(&tmp, &markdown)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        std::fs::rename(&tmp, &summary_path)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        // Update metadata.json.
        let meta_path = folder.join("metadata.json");
        if let Ok(mut meta) = metadata::Metadata::read(&meta_path) {
            meta.has_summary = true;
            let _ = meta.write_atomic(&meta_path);
        }

        // Update index.json.
        if let Ok(mut idx) = index::Index::load(&root) {
            for entry in idx.entries.iter_mut() {
                if entry.meeting_id == id_clone {
                    entry.has_summary = true;
                }
            }
            let _ = idx.write_atomic(&root);
        }

        tracing::info!("Summary generated for meeting {}", id_clone);

        Ok::<_, (StatusCode, String)>(json!({
            "meeting_id": id_clone,
            "summary": markdown,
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

// --- Settings ---

/// Request body for `POST /settings/llm`.
#[derive(Deserialize)]
struct UpdateLlmRequest {
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
}

/// `GET /settings/llm` — return current LLM settings.
///
/// The API key is returned in full so the settings pane can pre-fill the
/// input field. This is only reachable via the cefQuery IPC bridge (localhost),
/// not from page-level fetch.
async fn get_llm_settings(State(state): State<Arc<AppState>>) -> Json<Value> {
    let llm = state.llm.lock().unwrap().clone();
    Json(json!({
        "endpoint": llm.endpoint,
        "api_key_set": !llm.api_key.is_empty(),
        "api_key": llm.api_key,
        "model": llm.model,
        "enabled": llm.is_enabled(),
    }))
}

/// `POST /settings/llm` — update and persist LLM settings.
///
/// Accepts `endpoint`, `api_key`, and `model`. Any field left empty in the
/// request body clears the corresponding setting. The settings are persisted
/// to `~/.config/tfl/llm.json` and immediately available for summarization.
async fn update_llm_settings(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpdateLlmRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let settings = crate::state::LlmSettings {
        endpoint: req.endpoint.trim().to_string(),
        api_key: req.api_key.trim().to_string(),
        model: req.model.trim().to_string(),
    };

    // Persist to disk.
    settings.save().map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, format!("Failed to save settings: {e}"))
    })?;

    // Update in-memory state.
    *state.llm.lock().unwrap() = settings.clone();

    tracing::info!(
        "LLM settings updated: endpoint={}, model={}, key_set={}",
        settings.endpoint,
        settings.model,
        !settings.api_key.is_empty()
    );

    Ok(Json(json!({
        "endpoint": settings.endpoint,
        "api_key_set": !settings.api_key.is_empty(),
        "model": settings.model,
        "enabled": settings.is_enabled(),
    })))
}

/// `POST /settings/llm/test` — test the LLM connection.
///
/// Sends a minimal chat completion request ("Say 'ok'") to verify the
/// endpoint, API key, and model are valid. Returns the response or an error.
async fn test_llm_connection(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let llm = state.llm.lock().unwrap().clone();
    if llm.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "No LLM settings configured".to_string(),
        ));
    }

    // Send a minimal test prompt. This handler is async, so just await the
    // request directly — calling `Handle::current().block_on()` here would
    // panic ("Cannot start a runtime from within a runtime") and kill the
    // connection (surfaced in the UI as "returned 0").
    let result = crate::summary::test_connection(
        &llm.endpoint,
        &llm.api_key,
        &llm.model,
    )
    .await;

    match result {
        Ok(reply) => Ok(Json(json!({
            "ok": true,
            "reply": reply,
        }))),
        Err(e) => Ok(Json(json!({
            "ok": false,
            "error": e,
        }))),
    }
}
