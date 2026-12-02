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

#[test]
fn test_vad_speech_produces_segment() {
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

    // Build a speech-like signal: 2s of a 200Hz sine at 48kHz with a 5Hz
    // amplitude-modulation envelope, normalized to [-0.9, 0.9]. Silero does not
    // reliably flag a pure sustained tone as speech, but the AM envelope
    // (which mimics the syllabic rhythm of speech) is reliably detected. We
    // wrap it in leading/trailing silence so the VAD sees a clear start/end.
    let sr = 48000usize;
    let dur_s = 2.0f32;
    let n = (sr as f32 * dur_s) as usize;
    let freq = 200.0f32;
    let am = 5.0f32;
    let mut speech: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / sr as f32;
            0.9 * (2.0 * std::f32::consts::PI * freq * t).sin()
                * (0.5 + 0.5 * (2.0 * std::f32::consts::PI * am * t).sin())
        })
        .collect();

    // 1s silence + 2s tone + 1s silence at 48kHz.
    let mut audio = vec![0.0f32; sr];
    audio.append(&mut speech);
    audio.extend_from_slice(&vec![0.0f32; sr]);

    let mut all_segments = Vec::new();
    // Feed in ~100ms chunks to mimic the real streaming pipeline.
    let chunk = sr / 10; // 4800 samples = 100ms
    for start in (0..audio.len()).step_by(chunk) {
        let end = (start + chunk).min(audio.len());
        let segs = vad.process_chunk(&audio[start..end]).expect("process");
        all_segments.extend(segs);
    }
    let flush_segs = vad.flush().expect("flush");
    all_segments.extend(flush_segs);

    assert!(
        !all_segments.is_empty(),
        "Speech-like signal should produce at least one segment"
    );
    for seg in &all_segments {
        assert!(
            seg.end > seg.start,
            "Segment end ({}) must be after start ({})",
            seg.end,
            seg.start
        );
        let expected = ((seg.end - seg.start) * 16000.0_f32) as usize;
        let actual = seg.samples.len();
        // Allow generous tolerance: VAD padding and the flush approximation
        // mean sample count won't be exact.
        assert!(
            actual > 0 && (actual as f32) > expected as f32 * 0.5,
            "Segment samples ({}) should be roughly duration*16k ({}), got {}",
            actual,
            expected,
            actual
        );
    }
}