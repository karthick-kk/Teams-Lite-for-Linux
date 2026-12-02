use tfl_recorder::asr::model::ParakeetModel;

#[test]
fn test_parakeet_loads_from_meetily_path() {
    let model_dir = std::env::var("HOME")
        .map(|h| format!("{}/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8", h))
        .unwrap_or_else(|_| {
            "/home/ekrkaxx/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8"
                .to_string()
        });

    let dir = std::path::Path::new(&model_dir);
    if !dir.exists() {
        eprintln!("Skipping: Parakeet model not found at {}", dir.display());
        return;
    }

    let model = ParakeetModel::load(dir);
    assert!(model.is_ok(), "Model should load: {:?}", model.err());
}

#[test]
fn test_parakeet_transcribe_silence() {
    let model_dir = std::env::var("HOME")
        .map(|h| format!("{}/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8", h))
        .unwrap_or_else(|_| {
            "/home/ekrkaxx/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8"
                .to_string()
        });

    let dir = std::path::Path::new(&model_dir);
    if !dir.exists() {
        eprintln!("Skipping: model not found");
        return;
    }

    let model = ParakeetModel::load(dir).expect("model loads");
    // 1 second of silence at 16kHz.
    let silence = vec![0.0f32; 16000];
    let segments = model.transcribe(&silence, 16000).expect("transcribe");
    assert!(segments.is_empty(), "Silence should produce no segments");
}

use tfl_recorder::asr::vad::{ensure_vad_model, VadProcessor};

#[test]
fn test_vad_model_download_or_exists() {
    let cache = std::env::temp_dir().join("tfl-vad-test");
    let _ = std::fs::remove_dir_all(&cache);
    let path = ensure_vad_model(&cache);
    // In CI without network, this may fail — that's OK.
    if path.is_err() {
        eprintln!("Skipping VAD test: model download failed: {:?}", path.err());
        return;
    }
    let path = path.unwrap();
    assert!(path.exists());
    assert!(path.metadata().unwrap().len() > 100_000); // > 100KB
}

#[test]
fn test_vad_silence_produces_no_segments() {
    let cache = std::env::temp_dir().join("tfl-vad-test");
    let model_path = match ensure_vad_model(&cache) {
        Ok(p) => p,
        Err(_) => {
            eprintln!("Skipping: VAD model not available");
            return;
        }
    };

    let mut vad = match VadProcessor::new(&model_path) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Skipping: VAD init failed: {}", e);
            return;
        }
    };

    // Feed 2 seconds of silence at 48kHz.
    let silence = vec![0.0f32; 48000 * 2];
    let segments = vad.process_chunk(&silence).expect("process");
    assert!(segments.is_empty(), "Silence should not produce speech segments");

    let flush_segments = vad.flush().expect("flush");
    assert!(flush_segments.is_empty(), "Flush of silence should be empty");
}