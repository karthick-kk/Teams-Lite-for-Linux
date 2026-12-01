use std::sync::{Arc, Mutex};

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
            recording: Mutex::new(None),
            config,
        })
    }
}
