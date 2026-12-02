//! Offline ASR probe — transcribe a raw 16kHz mono f32 PCM file with Parakeet
//! directly (no VAD), and optionally compare against VAD-segmented decoding.
//!
//! Usage:
//!   cargo run --release --example asr_probe -- /path/to/audio.raw [--vad]
//!
//! Generate the raw file with:
//!   ffmpeg -i recording.ogg -ar 16000 -ac 1 -f f32le audio.raw
//!
//! `--vad` runs the same file through the VAD → Parakeet pipeline that the
//! recorder uses, so the two outputs can be compared to isolate whether the
//! garbling comes from the model or from VAD segmentation.

use std::path::Path;
use std::sync::{Arc, Mutex};

use tfl_recorder::asr::model::ParakeetModel;
use tfl_recorder::asr::vad::{ensure_vad_model, VadProcessor};

fn parakeet_dir() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    Path::new(&home).join(".local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8")
}

fn read_raw(path: &Path) -> std::io::Result<Vec<f32>> {
    let bytes = std::fs::read(path)?;
    Ok(bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let audio_path = args.next().unwrap_or_else(|| {
        eprintln!("Usage: asr_probe <audio.raw> [--vad]");
        std::process::exit(2);
    });
    let use_vad = args.any(|a| a == "--vad");

    let samples = read_raw(Path::new(&audio_path))?;
    println!(
        "Loaded {} samples ({:.1}s at 16kHz)",
        samples.len(),
        samples.len() as f32 / 16000.0
    );

    let model = ParakeetModel::load(&parakeet_dir())?;

    if !use_vad {
        // Direct whole-file transcription (chunked to keep the encoder happy:
        // Parakeet's encoder handles long input, but we cap at 60s chunks to
        // avoid huge memory spikes on long recordings).
        println!("\n=== Direct transcription (no VAD) ===");
        const CHUNK: usize = 60 * 16000;
        let t0 = std::time::Instant::now();
        for (i, chunk) in samples.chunks(CHUNK).enumerate() {
            let offset = (i * CHUNK) as f32 / 16000.0;
            let segs = model.transcribe(chunk, 16000)?;
            for s in segs {
                println!("[{:6.1}s] {}", offset + s.start, s.text);
            }
        }
        println!("(elapsed {:.1}s)", t0.elapsed().as_secs_f32());
        return Ok(());
    }

    // VAD-segmented path (mirrors the recorder).
    println!("\n=== VAD-segmented transcription ===");
    let vad_path = ensure_vad_model(&std::env::temp_dir().join("tfl-vad-test"))?;
    let mut vad = VadProcessor::new(&vad_path)?;
    let model = Arc::new(Mutex::new(model));

    let t0 = std::time::Instant::now();
    let mut all = Vec::new();

    // Feed in 20ms chunks like the pipeline does.
    const CHUNK: usize = 320; // 20ms at 16kHz
    for chunk in samples.chunks(CHUNK) {
        for seg in vad.process_chunk(chunk)? {
            all.push(seg);
        }
    }
    for seg in vad.flush()? {
        all.push(seg);
    }

    println!("VAD produced {} segments", all.len());
    for seg in &all {
        let dur = seg.end - seg.start;
        println!(
            "  VAD seg: start={:.1}s end={:.1}s dur={:.1}s samples={}",
            seg.start, seg.end, dur, seg.samples.len()
        );
        let m = model.lock().unwrap();
        let asr = m.transcribe(&seg.samples, 16000)?;
        if asr.is_empty() {
            println!("    (no text)");
        }
        for s in asr {
            println!(
                "[{:6.1}-{:6.1}s] {}",
                seg.start + s.start,
                (seg.start + s.end).min(seg.end),
                s.text
            );
        }
    }
    println!("(elapsed {:.1}s)", t0.elapsed().as_secs_f32());

    Ok(())
}
