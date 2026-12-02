use tfl_recorder::api;
use tfl_recorder::asr::model::{parakeet_files_exist, ParakeetModel};
use tfl_recorder::diarize::Diarizer;
use tfl_recorder::state::{AppState, ModelDownloadStatus, SidecarConfig};
use tracing::info;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter("tfl_recorder=debug,info")
        .init();

    let config = SidecarConfig::default();
    let state = AppState::new(config.clone());

    // Load ASR model in background (don't block startup). Resolution order:
    //   1. Meetily path (config.asr_models_dir) — if user has Meetily installed
    //   2. TFL's own cache (config.parakeet_models_dir) — if previously downloaded
    //   3. Not found — leave models_ready=false; user triggers download via pill UI
    {
        let state = state.clone();
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            let meetily_dir = std::path::Path::new(&config.asr_models_dir);
            let tfl_dir = std::path::Path::new(&config.parakeet_models_dir);

            let model_dir = if parakeet_files_exist(meetily_dir) {
                info!("Loading Parakeet model from Meetily path: {}", meetily_dir.display());
                *state.model_download_status.lock().unwrap() = ModelDownloadStatus::NotRequired;
                meetily_dir
            } else if parakeet_files_exist(tfl_dir) {
                info!("Loading Parakeet model from TFL cache: {}", tfl_dir.display());
                *state.model_download_status.lock().unwrap() = ModelDownloadStatus::NotRequired;
                tfl_dir
            } else {
                tracing::warn!(
                    "Parakeet model not found. Checked:\n  {}\n  {}\n\
                     ASR disabled — use the pill download button to install.",
                    meetily_dir.display(),
                    tfl_dir.display()
                );
                *state.model_download_status.lock().unwrap() = ModelDownloadStatus::NotDownloaded;
                return;
            };

            match ParakeetModel::load(model_dir) {
                Ok(model) => {
                    info!("Parakeet model loaded successfully");
                    *state.asr_model.lock().unwrap() =
                        Some(std::sync::Arc::new(std::sync::Mutex::new(model)));
                    state
                        .models_ready
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                Err(e) => {
                    tracing::warn!("Parakeet model load failed (ASR disabled): {}", e);
                    *state.model_download_status.lock().unwrap() =
                        ModelDownloadStatus::Failed(format!("Model load failed: {}", e));
                }
            }
        });
    }

    // Load diarization models in background (same pattern as Parakeet).
    {
        let state = state.clone();
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            let model_cache = std::path::PathBuf::from(&config.diarization_models_dir);
            match tfl_recorder::diarize::models::ensure_diarization_models(&model_cache) {
                Ok(model_dir) => {
                    info!("Loading diarization models from {}", model_dir.display());
                    match Diarizer::new(&model_dir) {
                        Ok(diarizer) => {
                            info!("Diarization models loaded successfully");
                            *state.diarize_model.lock().unwrap() =
                                Some(std::sync::Arc::new(diarizer));
                            state
                                .diarize_ready
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        Err(e) => {
                            tracing::warn!("Diarization model load failed (speaker ID disabled): {}", e);
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("Diarization models unavailable (speaker ID disabled): {}", e);
                }
            }
        });
    }

    // Bind to OS-assigned port on loopback only
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    // Print port for parent process to read
    println!("PORT={}", addr.port());

    let app = api::router(state);
    info!("tfl-recorder listening on {}", addr);

    axum::serve(listener, app).await?;
    Ok(())
}
