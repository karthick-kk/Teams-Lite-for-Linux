use std::sync::Arc;
use tokio::sync::RwLock;

/// Global application state shared across axum handlers.
#[derive(Debug)]
pub struct AppState {
    /// Current recording session info, or None if not recording.
    pub recording: RwLock<Option<RecordingState>>,
    /// Sidecar configuration loaded at startup.
    pub config: SidecarConfig,
}

#[derive(Debug, Clone)]
pub struct RecordingState {
    pub meeting_id: String,
    pub title: String,
    pub folder_path: String,
    pub started_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone)]
pub struct SidecarConfig {
    pub recording_dir: String,
    pub sample_rate: u32,
}

impl Default for SidecarConfig {
    fn default() -> Self {
        let dir = std::env::var("TFL_RECORDING_DIR").unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            format!("{}/Documents/tfl-recordings", home)
        });
        Self {
            recording_dir: dir,
            sample_rate: 48000,
        }
    }
}

impl AppState {
    pub fn new(config: SidecarConfig) -> Arc<Self> {
        Arc::new(Self {
            recording: RwLock::new(None),
            config,
        })
    }
}