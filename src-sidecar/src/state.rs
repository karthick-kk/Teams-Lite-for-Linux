use std::sync::{Arc, Mutex};

use crate::asr::model::ParakeetModel;
use crate::diarize::Diarizer;
use crate::transcript::TranscriptStore;

/// Global application state shared across axum handlers.
///
/// `recording` holds the live [`RecordingSession`] (if any) behind a
/// `std::sync::Mutex`. The session is `!Send` (it owns a `cpal::Stream` and a
/// `std::thread::JoinHandle`), so all access goes through `spawn_blocking` in
/// the axum handlers — never directly from an async context.
pub struct AppState {
    /// Current recording session, or `None` if idle.
    pub recording: Mutex<Option<crate::recording::RecordingSession>>,
    /// Sidecar configuration loaded at startup.
    pub config: SidecarConfig,
    /// Loaded Parakeet model (None if not loaded / unavailable).
    ///
    /// The model is wrapped in `Arc<Mutex<ParakeetModel>>` so the ASR worker
    /// thread can share it across recordings instead of consuming it by value
    /// (`ort::Session` is not `Clone`).
    pub asr_model: Mutex<Option<Arc<Mutex<ParakeetModel>>>>,
    /// Whether models are loaded and ready.
    pub models_ready: std::sync::atomic::AtomicBool,
    /// Transcript store for the current recording (None when idle).
    pub transcript_store: Mutex<Option<Arc<TranscriptStore>>>,
    /// Loaded diarization model (None if not loaded / unavailable).
    pub diarize_model: Mutex<Option<Arc<Diarizer>>>,
    /// Whether the diarization model is loaded and ready.
    pub diarize_ready: std::sync::atomic::AtomicBool,
    /// Current diarization status for the overlay.
    pub diarize_status: Mutex<DiarizeStatus>,
    /// Speaker count from last diarization run (for overlay display).
    pub diarize_speaker_count: Mutex<Option<u32>>,
}

#[derive(Debug, Clone)]
pub struct SidecarConfig {
    pub recording_dir: String,
    pub sample_rate: u32,
    /// Directory containing the Parakeet model files.
    /// Default: ~/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8
    pub asr_models_dir: String,
    /// Directory for caching downloaded models (e.g. silero_vad.onnx).
    /// Default: ~/.cache/tfl/models
    pub model_cache_dir: String,
    /// Directory for diarization models.
    /// Default: ~/.cache/tfl/diarization
    pub diarization_models_dir: String,
    /// Whether speaker identification is enabled (tray toggle).
    pub speaker_identification: bool,
    /// OpenAI-compatible endpoint for LLM summarization (base URL, e.g.
    /// `http://localhost:20128/v1`). Empty disables summarization.
    pub llm_endpoint: String,
    /// API key for the LLM endpoint (empty = no auth header).
    pub llm_api_key: String,
    /// Model name to request (e.g. `clef-kiro`).
    pub llm_model: String,
}

/// Diarization status for the overlay.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiarizeStatus {
    Idle,
    Processing,
    Complete,
}

impl Default for SidecarConfig {
    fn default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        let recording_dir = std::env::var("TFL_RECORDING_DIR")
            .unwrap_or_else(|_| format!("{}/Documents/tfl-recordings", home));
        let asr_models_dir = std::env::var("TFL_ASR_MODELS_DIR").unwrap_or_else(|_| {
            format!(
                "{}/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8",
                home
            )
        });
        let model_cache_dir = std::env::var("TFL_MODEL_CACHE_DIR")
            .unwrap_or_else(|_| format!("{}/.cache/tfl/models", home));
        let diarization_models_dir = std::env::var("TFL_DIARIZATION_MODELS_DIR")
            .unwrap_or_else(|_| format!("{}/.cache/tfl/diarization", home));
        let speaker_identification = std::env::var("TFL_SPEAKER_IDENTIFICATION")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(true);
        let llm_endpoint = std::env::var("TFL_LLM_ENDPOINT").unwrap_or_default();
        let llm_api_key = std::env::var("TFL_LLM_API_KEY").unwrap_or_default();
        let llm_model = std::env::var("TFL_LLM_MODEL").unwrap_or_default();
        Self {
            recording_dir,
            sample_rate: 48000,
            asr_models_dir,
            model_cache_dir,
            diarization_models_dir,
            speaker_identification,
            llm_endpoint,
            llm_api_key,
            llm_model,
        }
    }
}

/// Whether summarization is configured (endpoint + model both set).
impl SidecarConfig {
    pub fn summarization_enabled(&self) -> bool {
        !self.llm_endpoint.is_empty() && !self.llm_model.is_empty()
    }
}

impl AppState {
    pub fn new(config: SidecarConfig) -> Arc<Self> {
        Arc::new(Self {
            recording: Mutex::new(None),
            config,
            asr_model: Mutex::new(None),
            models_ready: std::sync::atomic::AtomicBool::new(false),
            transcript_store: Mutex::new(None),
            diarize_model: Mutex::new(None),
            diarize_ready: std::sync::atomic::AtomicBool::new(false),
            diarize_status: Mutex::new(DiarizeStatus::Idle),
            diarize_speaker_count: Mutex::new(None),
        })
    }

    pub fn is_models_ready(&self) -> bool {
        self.models_ready.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn is_diarize_ready(&self) -> bool {
        self.diarize_ready.load(std::sync::atomic::Ordering::Relaxed)
    }
}
