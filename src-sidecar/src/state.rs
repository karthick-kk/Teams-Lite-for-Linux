use std::sync::{Arc, Mutex};

use crate::asr::model::ParakeetModel;
use crate::diarize::Diarizer;
use crate::transcript::TranscriptStore;

/// LLM settings that can be changed at runtime via the settings API.
///
/// Persisted as `~/.config/tfl/llm.json` so they survive restarts without
/// requiring C++ config-file involvement. At startup, the JSON file overrides
/// env-var defaults (`TFL_LLM_ENDPOINT` etc.).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct LlmSettings {
    /// OpenAI-compatible base URL (e.g. `https://api.openai.com/v1`).
    #[serde(default)]
    pub endpoint: String,
    /// API key (empty = no Authorization header).
    #[serde(default)]
    pub api_key: String,
    /// Model name to request (e.g. `gpt-4o`).
    #[serde(default)]
    pub model: String,
}

impl LlmSettings {
    /// Path to the persisted settings file: `~/.config/tfl/llm.json`.
    fn persistence_path() -> std::path::PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        std::path::PathBuf::from(format!("{}/.config/tfl", home)).join("llm.json")
    }

    /// Load from disk, falling back to defaults if the file doesn't exist.
    pub fn load() -> Self {
        let path = Self::persistence_path();
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                match serde_json::from_str::<Self>(&content) {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!("Failed to parse {}: {}", path.display(), e);
                        Self::default()
                    }
                }
            }
            Err(_) => Self::default(),
        }
    }

    /// Persist to disk atomically.
    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::persistence_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Whether summarization is configured (endpoint + model both set).
    pub fn is_enabled(&self) -> bool {
        !self.endpoint.is_empty() && !self.model.is_empty()
    }

    /// Whether all fields are empty (nothing configured).
    pub fn is_empty(&self) -> bool {
        self.endpoint.is_empty() && self.api_key.is_empty() && self.model.is_empty()
    }
}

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
    /// Live LLM settings (endpoint, API key, model) — mutable at runtime via
    /// the settings API. Summarization reads these at call time so changes
    /// take effect immediately without restarting the sidecar.
    pub llm: Mutex<LlmSettings>,
    /// Parakeet model download status (polled by the pill UI).
    pub model_download_status: Mutex<ModelDownloadStatus>,
}

#[derive(Debug, Clone)]
pub struct SidecarConfig {
    pub recording_dir: String,
    pub sample_rate: u32,
    /// Directory containing the Parakeet model files (Meetily's path, checked
    /// first for backward compat).
    /// Default: ~/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8
    pub asr_models_dir: String,
    /// TFL's own Parakeet model download directory (used when the Meetily path
    /// is empty and the user clicks "download" in the pill).
    /// Default: ~/.cache/tfl/models/parakeet-tdt-0.6b-v3-int8
    pub parakeet_models_dir: String,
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

/// Parakeet model download status, surfaced to the pill UI via `/models/status`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelDownloadStatus {
    /// Model was found at startup (Meetily install or previously downloaded).
    NotRequired,
    /// Model is missing and the user hasn't triggered a download yet.
    NotDownloaded,
    /// Download in progress: which file, bytes downloaded so far, total bytes.
    Downloading {
        current_file: String,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    /// All files downloaded and model loaded successfully.
    Completed,
    /// Download or load failed.
    Failed(String),
}

impl Default for ModelDownloadStatus {
    fn default() -> Self {
        Self::NotDownloaded
    }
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
        let parakeet_models_dir = std::env::var("TFL_PARAKEET_MODELS_DIR")
            .unwrap_or_else(|_| format!("{}/.cache/tfl/models/parakeet-tdt-0.6b-v3-int8", home));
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
            parakeet_models_dir,
            model_cache_dir,
            diarization_models_dir,
            speaker_identification,
            llm_endpoint,
            llm_api_key,
            llm_model,
        }
    }
}

impl AppState {
    pub fn new(config: SidecarConfig) -> Arc<Self> {
        // Load persisted LLM settings from ~/.config/tfl/llm.json. If the file
        // doesn't exist or is incomplete, fall back to env-var values from
        // SidecarConfig so existing TFL_LLM_* setups keep working.
        let mut llm = LlmSettings::load();
        if llm.endpoint.is_empty() {
            llm.endpoint = config.llm_endpoint.clone();
        }
        if llm.api_key.is_empty() {
            llm.api_key = config.llm_api_key.clone();
        }
        if llm.model.is_empty() {
            llm.model = config.llm_model.clone();
        }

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
            llm: Mutex::new(llm),
            model_download_status: Mutex::new(ModelDownloadStatus::NotDownloaded),
        })
    }

    pub fn is_models_ready(&self) -> bool {
        self.models_ready.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn is_diarize_ready(&self) -> bool {
        self.diarize_ready.load(std::sync::atomic::Ordering::Relaxed)
    }
}
