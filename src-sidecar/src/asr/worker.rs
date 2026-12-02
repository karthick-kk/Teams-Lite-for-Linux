//! Transcription worker — runs on a dedicated OS thread (Parakeet inference
//! is blocking CPU work). Receives mixed 48kHz audio from the recording
//! pipeline, runs VAD → Parakeet, and writes transcript segments.

use anyhow::Result;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tracing::{error, info};

use crate::asr::model::ParakeetModel;
use crate::asr::vad::VadProcessor;
use crate::transcript::TranscriptStore;

/// Spawn the transcription worker thread.
/// Returns the sender for feeding 48kHz mixed audio chunks.
pub fn spawn(
    model: Arc<Mutex<ParakeetModel>>,
    mut vad: VadProcessor,
    store: Arc<TranscriptStore>,
    transcript_path: PathBuf,
) -> mpsc::UnboundedSender<Vec<f32>> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<f32>>();

    std::thread::Builder::new()
        .name("asr-worker".to_string())
        .spawn(move || {
            info!("ASR worker thread started");

            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                while let Some(chunk) = rx.blocking_recv() {
                    if let Err(e) = process_chunk(
                        &model,
                        &mut vad,
                        &store,
                        &transcript_path,
                        &chunk,
                    ) {
                        error!("ASR worker error: {}", e);
                    }
                }

                // Flush remaining VAD buffer.
                match vad.flush() {
                    Ok(segments) => {
                        for seg in segments {
                            if let Err(e) = decode_and_store(
                                &model, &store, &transcript_path, &seg.samples, seg.start, seg.end,
                            ) {
                                error!("ASR flush decode error: {}", e);
                            }
                        }
                    }
                    Err(e) => {
                        error!("VAD flush error: {}", e);
                    }
                }
            }));

            if result.is_err() {
                error!("ASR worker thread panicked — transcription stopped for this recording");
            }
            info!("ASR worker thread finished");
        })
        .expect("Failed to spawn ASR worker thread");

    tx
}

/// Process one audio chunk: VAD → decode speech segments → store.
fn process_chunk(
    model: &Arc<Mutex<ParakeetModel>>,
    vad: &mut VadProcessor,
    store: &TranscriptStore,
    transcript_path: &std::path::Path,
    chunk: &[f32],
) -> Result<()> {
    let vad_segments = vad.process_chunk(chunk)?;

    for seg in vad_segments {
        decode_and_store(
            model, store, transcript_path, &seg.samples, seg.start, seg.end,
        )?;
    }

    Ok(())
}

/// Decode a speech segment with Parakeet and store the transcript.
fn decode_and_store(
    model: &Arc<Mutex<ParakeetModel>>,
    store: &TranscriptStore,
    transcript_path: &std::path::Path,
    samples: &[f32],
    start: f32,
    end: f32,
) -> Result<()> {
    let model = model.lock().unwrap();
    let asr_segments = model.transcribe(samples, 16000)?;

    for asr_seg in asr_segments {
        // Adjust timestamps from VAD-relative to recording-relative, and clamp
        // to the VAD segment's own end bound so a decode can't overshoot it.
        let abs_start = start + asr_seg.start;
        let abs_end = (start + asr_seg.end).min(end);

        store.add(&asr_seg.text, abs_start, abs_end, transcript_path)?;
        info!(
            "Transcript segment [{:.1}-{:.1}s]: {}",
            abs_start, abs_end, asr_seg.text
        );
    }

    Ok(())
}