//! Silero VAD wrapper — resamples 48kHz → 16kHz, feeds 512-sample windows,
//! extracts speech segments. Downloads `silero_vad.onnx` on first use.
//!
//! Ports Meetily's `audio/vad.rs` pattern: a `VadProcessor` that accepts
//! arbitrary-length 48kHz chunks and returns completed speech segments.
//!
//! Audio arrives from the capture pipeline at 48kHz mono f32. The VAD model
//! requires 16kHz, so we resample down with `rubato` (FFT-based) before
//! feeding 512-sample (32ms) windows to the Silero ONNX model. When a speech
//! segment ends, `silero-rs` returns the speech samples (already at 16kHz)
//! plus millisecond timestamps; we forward those as `VadSegment`s.

use anyhow::{anyhow, Context, Result};
use rubato::{FftFixedIn, Resampler};
use std::path::{Path, PathBuf};

/// Silero VAD operates at 16kHz.
const VAD_SAMPLE_RATE: usize = 16000;
/// Input sample rate from the capture pipeline (Teams audio is 48kHz mono f32).
const INPUT_SAMPLE_RATE: usize = 48000;
/// Silero VAD window size: 512 samples = 32ms at 16kHz. Do NOT change — the
/// model was trained on this exact frame size.
const VAD_WINDOW_SIZE: usize = 512;
/// Resampler input chunk size (in 48kHz frames). The FftFixedIn resampler
/// requires a fixed input length per call; 1024 frames at 48kHz = ~21.3ms and
/// yields a whole number of 16kHz frames (1024/3 = 341.3 → rounded by the
/// resampler to its internal FFT block size). We accumulate until this many
/// input frames are buffered, then resample.
const RESAMPLE_CHUNK: usize = 1024;

/// Download the Silero VAD model if not present.
///
/// Cache path: `cache_dir/silero_vad.onnx`.
/// Source: the silero-rs repo's embedded v6.2 model (~2.3MB).
pub fn ensure_vad_model(cache_dir: &Path) -> Result<PathBuf> {
    let model_path = cache_dir.join("silero_vad.onnx");
    if model_path.exists() {
        return Ok(model_path);
    }

    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("Creating cache dir: {}", cache_dir.display()))?;

    // NOTE: The URL must point to the Silero VAD v5/v6 ONNX model that
    // silero-rs (v6.2) expects — inputs `input`[-1,-1], `state`[2,-1,128],
    // `sr`[]. The sherpa-onnx release serves an older v4 model (inputs
    // `x`[1,512], `h`/`c`[2,1,64]) that is incompatible with silero-rs's
    // `forward()` which prepends a 64-sample context and uses a single 128-dim
    // state tensor. We fetch from the silero-rs repo's embedded model.
    let url =
        "https://raw.githubusercontent.com/emotechlab/silero-rs/main/models/silero_vad.onnx";
    tracing::info!("Downloading Silero VAD model from {}", url);

    let response =
        reqwest::blocking::get(url).context("Failed to fetch Silero VAD model")?;

    if !response.status().is_success() {
        return Err(anyhow!(
            "VAD model download failed: HTTP {}",
            response.status()
        ));
    }

    let bytes = response
        .bytes()
        .context("Failed to read VAD model bytes")?;
    std::fs::write(&model_path, &bytes)
        .with_context(|| format!("Writing VAD model to {}", model_path.display()))?;

    tracing::info!(
        "Silero VAD model saved to {} ({} bytes)",
        model_path.display(),
        bytes.len()
    );
    Ok(model_path)
}

/// A speech segment detected by VAD.
pub struct VadSegment {
    /// 16kHz mono f32 samples of the speech.
    pub samples: Vec<f32>,
    /// Start time in seconds from recording start.
    pub start: f32,
    /// End time in seconds from recording start.
    pub end: f32,
}

/// Continuous VAD processor that accepts 48kHz chunks and yields 16kHz speech
/// segments.
///
/// Internally buffers input samples, resamples 48kHz→16kHz, then feeds
/// 512-sample windows to a `silero_rs::VadSession`. Completed speech segments
/// (emitted on `SpeechEnd` transitions) are returned from `process_chunk` /
/// `flush`.
pub struct VadProcessor {
    session: silero_rs::VadSession,
    resampler: FftFixedIn<f32>,
    /// Input buffer for 48kHz samples waiting to be resampled.
    input_buf: Vec<f32>,
    /// Resampled 16kHz samples waiting for VAD processing.
    resampled_buf: Vec<f32>,
    /// End time (seconds) of the last segment already returned to the caller.
    ///
    /// silero-rs keeps `cached_active_speech` populated after a `SpeechEnd`,
    /// and `get_current_speech()` returns that cache whenever no speech is in
    /// progress. Without this guard, `flush()` re-emits the last completed
    /// segment, producing duplicate transcript lines. We only emit from
    /// `flush()` if the cached speech extends past what we already returned.
    last_emitted_end_s: f32,
}

impl VadProcessor {
    /// Create a new VAD processor.
    ///
    /// `vad_model_path` points to a `silero_vad.onnx` file (obtain via
    /// [`ensure_vad_model`]).
    pub fn new(vad_model_path: &Path) -> Result<Self> {
        // VAD config — tuned for Teams-call speech.
        //
        // The previous config (redemption 500ms, min_speech 250ms, neg 0.35)
        // over-segmented: any half-second pause ended a segment, so Parakeet
        // got 2–5s fragments with no context, producing garbled output with
        // chopped syllables at boundaries. These values produce longer
        // segments that give the model enough context for accurate decoding.
        let config = silero_rs::VadConfig {
            sample_rate: VAD_SAMPLE_RATE,
            positive_speech_threshold: 0.35,
            negative_speech_threshold: 0.15,
            redemption_time: std::time::Duration::from_millis(1500),
            pre_speech_pad: std::time::Duration::from_millis(300),
            post_speech_pad: std::time::Duration::from_millis(500),
            min_speech_time: std::time::Duration::from_millis(250),
        };

        // Without the `static-model` feature we must load the ONNX from disk.
        let session = silero_rs::VadSession::new_from_path(vad_model_path, config)
            .map_err(|e| anyhow!("Failed to create VAD session: {}", e))?;

        // FftFixedIn resampler: fixed input length, variable output length.
        // 1 channel, chunk = RESAMPLE_CHUNK input frames. For 48k→16k the GCD
        // is 3, so the internal FFT block is 48/3=16 in / 16/3... resolved by
        // the library to whole multiples.
        let resampler = FftFixedIn::new(
            INPUT_SAMPLE_RATE,
            VAD_SAMPLE_RATE,
            RESAMPLE_CHUNK,
            2, // sub_chunks hint
            1, // 1 channel
        )?;

        Ok(Self {
            session,
            resampler,
            input_buf: Vec::new(),
            resampled_buf: Vec::new(),
            last_emitted_end_s: 0.0,
        })
    }

    /// Process a chunk of 48kHz mono f32 samples.
    ///
    /// Returns completed speech segments (16kHz f32 samples) with timestamps
    /// relative to the start of the recording.
    pub fn process_chunk(&mut self, samples: &[f32]) -> Result<Vec<VadSegment>> {
        // Resample 48kHz → 16kHz.
        self.input_buf.extend_from_slice(samples);

        // Process in RESAMPLE_CHUNK-sized input blocks. The resampler requires
        // exactly `input_frames_next()` (= chunk_size_in) input frames per
        // call; leftover samples stay buffered for the next call.
        while self.input_buf.len() >= RESAMPLE_CHUNK {
            let chunk: Vec<f32> = self.input_buf.drain(..RESAMPLE_CHUNK).collect();
            let input = vec![chunk];
            let resampled = self
                .resampler
                .process(&input, None)
                .map_err(|e| anyhow!("Resample error: {}", e))?;
            if let Some(r) = resampled.into_iter().next() {
                self.resampled_buf.extend(r);
            }
        }

        // Feed VAD in 512-sample windows.
        self.drain_windows()
    }

    /// Flush any buffered speech at end of recording.
    ///
    /// Resamples any remaining 48kHz input, pads leftover resampled samples to
    /// a full window, processes them, then resets the session and resampler.
    /// If speech was in progress (not yet ended), the cached active speech is
    /// emitted as a final segment.
    pub fn flush(&mut self) -> Result<Vec<VadSegment>> {
        // Resample any remaining 48kHz input before shutting down.
        self.flush_input_buf()?;

        // Process any remaining resampled samples (pad to a full window so the
        // model gets a complete 512-sample frame).
        if !self.resampled_buf.is_empty() {
            let mut padded = std::mem::take(&mut self.resampled_buf);
            padded.resize(VAD_WINDOW_SIZE, 0.0);
            let _ = self
                .session
                .process(&padded)
                .map_err(|e| anyhow!("VAD process error: {}", e))?;
        }

        // silero-rs has no explicit flush. If speech is still in progress,
        // emit the cached active speech as a final segment.
        let mut segments = Vec::new();
        let active = self.session.get_current_speech();
        if !active.is_empty() {
            let session_time = self.session.session_time();
            let end_s = session_time.as_secs_f32();
            // The session doesn't expose the in-progress start_ms publicly, so
            // approximate start from the sample count: duration of the cached
            // speech at 16kHz gives the segment length, end is session time.
            let dur_s = (active.len() as f32) / (VAD_SAMPLE_RATE as f32);
            let start_s = (end_s - dur_s).max(0.0);
            // Guard against re-emitting the last completed segment. silero-rs
            // keeps `cached_active_speech` populated after a SpeechEnd, and
            // `get_current_speech()` returns that cache whenever no new speech
            // is in progress. If the cached speech starts at or before the
            // furthest point we already returned via drain_windows, it's the
            // same segment — skip it to avoid duplicate transcript lines.
            if start_s < self.last_emitted_end_s {
                tracing::debug!(
                    "VAD flush: skipping cached speech (start={:.1}s < last_emitted={:.1}s)",
                    start_s, self.last_emitted_end_s
                );
            } else {
                segments.push(VadSegment {
                    samples: active.to_vec(),
                    start: start_s,
                    end: end_s,
                });
            }
        }

        // Reset so the processor can be reused for a new recording.
        self.session.reset();
        self.resampler.reset();
        self.input_buf.clear();
        self.resampled_buf.clear();
        self.last_emitted_end_s = 0.0;

        Ok(segments)
    }

    /// Resample any leftover 48kHz input through to 16kHz, including the
    /// resampler's internal FFT tail, so nothing is dropped at end of stream.
    fn flush_input_buf(&mut self) -> Result<()> {
        let frames_next = self.resampler.input_frames_next();

        // Pad the leftover input to a full input frame and resample it.
        if !self.input_buf.is_empty() {
            let mut chunk = std::mem::take(&mut self.input_buf);
            chunk.resize(frames_next, 0.0);
            let input = vec![chunk];
            let resampled = self
                .resampler
                .process(&input, None)
                .map_err(|e| anyhow!("Resample error: {}", e))?;
            if let Some(r) = resampled.into_iter().next() {
                self.resampled_buf.extend(r);
            }
        }

        // Flush the resampler's internal FFT tail.
        let resampled = self
            .resampler
            .process_partial::<Vec<f32>>(None, None)
            .map_err(|e| anyhow!("Resample flush error: {}", e))?;
        if let Some(r) = resampled.into_iter().next() {
            self.resampled_buf.extend(r);
        }

        Ok(())
    }

    /// Drain complete 512-sample windows from `resampled_buf` through the VAD,
    /// collecting any `SpeechEnd` transitions into segments.
    fn drain_windows(&mut self) -> Result<Vec<VadSegment>> {
        let mut segments = Vec::new();
        while self.resampled_buf.len() >= VAD_WINDOW_SIZE {
            let window: Vec<f32> = self.resampled_buf.drain(..VAD_WINDOW_SIZE).collect();
            let transitions = self
                .session
                .process(&window)
                .map_err(|e| anyhow!("VAD process error: {}", e))?;

            for t in transitions {
                if let silero_rs::VadTransition::SpeechEnd {
                    samples,
                    start_timestamp_ms,
                    end_timestamp_ms,
                    ..
                } = t
                {
                    let start = start_timestamp_ms as f32 / 1000.0;
                    let mut end = end_timestamp_ms as f32 / 1000.0;
                    // silero-rs can emit end < start when post_speech_pad is
                    // smaller than the pre-speech pad already folded into
                    // start_timestamp_ms (seen as "[15.7-14.1s]" in the log).
                    // Clamp so downstream code never sees a negative range.
                    if end < start {
                        end = start;
                    }
                    // Track the furthest point we've emitted so flush() does
                    // not re-emit this same speech from the VAD's cache.
                    self.last_emitted_end_s = self.last_emitted_end_s.max(end);
                    segments.push(VadSegment { samples, start, end });
                }
                // SpeechStart transitions don't carry segments; ignore.
            }
        }
        Ok(segments)
    }
}
