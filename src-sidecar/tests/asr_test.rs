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