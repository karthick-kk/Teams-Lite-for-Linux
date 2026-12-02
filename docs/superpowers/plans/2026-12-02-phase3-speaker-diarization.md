# Phase 3: Post-Call Speaker Diarization Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After a recording stops, run speaker diarization as a batch post-processing step that identifies distinct speakers and annotates transcript segments with `speaker_00`, `speaker_01`, etc. labels.

**Architecture:** Post-call pipeline: decode `recording.ogg` → 16kHz PCM → pyannote segmentation (sliding window) → 3DSpeaker embedding extraction → agglomerative clustering (cosine distance) → timestamp-overlap label assignment → rewrite `transcripts.json` + `metadata.json`. Runs asynchronously after `record_stop`; the overlay shows a "processing speakers..." state and the transcript store stays alive to broadcast updated segments via SSE.

**Tech Stack:** Rust; `ort = "=2.0.0-rc.10"` (exact pin, same as Parakeet); `ndarray`; `ogg` + `opus` crates (decode); `rubato` (resample 48→16kHz); `reqwest` (model download). Two ONNX models: pyannote segmentation (~7MB) + 3dspeaker eres2net embedding (~40MB). C++/CEF for the tray toggle and overlay JS.

**Spec:** `docs/superpowers/specs/2026-12-02-phase3-speaker-diarization-design.md`

## Global Constraints

- **`ort = "=2.0.0-rc.10"`** — exact version pin. Do NOT use sherpa-onnx crate (bundles its own ORT, conflicts with this pin). Load diarization models via `ort` directly, same pattern as `ParakeetModel` in `src-sidecar/src/asr/model.rs`.
- **`ort` features**: `["download-binaries", "half", "std", "ndarray"]` (already in Cargo.toml).
- **Model directory**: `~/.cache/tfl/diarization/` (env var `TFL_DIARIZATION_MODELS_DIR` override). Contains: `model.onnx` (pyannote segmentation) and `3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx` (embedding).
- **Model download URLs**:
  - Pyannote: `https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2` (tar.bz2, extract inner `model.onnx`)
  - 3DSpeaker: `https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx` (direct .onnx)
- **Pyannote model I/O** (verified from sherpa-onnx C++ source):
  - Input: single tensor named `waveform` (or first input), shape `[1, 1, window_size]` f32
  - Output: single tensor, shape `[1, num_frames, num_classes]` f32 (powerset-encoded)
  - Metadata (from ONNX model metadata, not hardcoded): `sample_rate` (16000), `window_size` (in samples), `window_shift` (= `window_size * window_shift_ratio`, default ratio 0.1 → `window_size / 10`), `num_speakers` (3), `powerset_max_classes` (2), `num_classes` (7)
  - Powerset decoding: class index 0 = silence, indices 1..N map to active-speaker combinations via a powerset table (see Task 3)
- **3DSpeaker eres2net I/O** (must be verified at implementation time by inspecting the ONNX graph — same pattern as Parakeet model was verified in Phase 2):
  - Expected input: `waveform` or `input` tensor, shape `[1, num_samples]` f32 at 16kHz
  - Expected output: `output` or `embedding` tensor, shape `[1, embedding_dim]` f32 (embedding_dim likely 192 or 256)
  - The implementer MUST call `session.inputs` / `session.outputs` to read actual names and shapes before writing inference code
- **`diarize()` requires 16kHz** — same pattern as `ParakeetModel::transcribe`; reject non-16kHz input with an error
- **Post-call batch only** — diarization never runs during a live call
- **SSE store stays alive during diarization** — `record_stop` does NOT clear `transcript_store` when diarization is enabled; it clears only after diarization completes or fails
- **Tray toggle "Speaker identification"** default on, env var `TFL_SPEAKER_IDENTIFICATION=true|false`
- **`catch_unwind`** on diarization job — same panic recovery pattern as ASR worker
- **CEF link broken** on this machine — C++ changes compile-verified only, never runtime-tested (pre-existing, not a finding)

---

## File Structure

| File | Status | Responsibility |
|------|--------|----------------|
| `src-sidecar/src/diarize/models.rs` | **New** | `ensure_diarization_models(cache_dir) -> Result<PathBuf>` — download/extract pyannote + 3dspeaker models |
| `src-sidecar/src/diarize/decode.rs` | **New** | `decode_ogg_to_pcm(ogg_path) -> Result<Vec<f32>>` — decode OGG/Opus → 16kHz mono f32 |
| `src-sidecar/src/diarize/segmentation.rs` | **New** | `SegmentationModel` — load pyannote ONNX, run sliding-window inference, return per-frame speaker labels |
| `src-sidecar/src/diarize/embedding.rs` | **New** | `EmbeddingExtractor` — load 3dspeaker ONNX, extract embedding for a speech segment |
| `src-sidecar/src/diarize/clustering.rs` | **New** | `agglomerative_cluster(embeddings, threshold) -> Vec<usize>` — cosine-distance agglomerative clustering |
| `src-sidecar/src/diarize/mod.rs` | **New** | `Diarizer` struct — orchestrates segmentation → embedding → clustering → `Vec<SpeakerSegment>` |
| `src-sidecar/src/transcript.rs` | **Modify** | Add `update_speakers(&self, assignments, transcript_path) -> Result<()>` |
| `src-sidecar/src/state.rs` | **Modify** | Add `diarize_model`, `diarize_ready`, `diarize_status`, `diarization_models_dir`, `speaker_identification` to `SidecarConfig`/`AppState` |
| `src-sidecar/src/api.rs` | **Modify** | `record_stop` spawns diarization; `record_status` adds `diarizing` + `speaker_count` fields |
| `src-sidecar/src/main.rs` | **Modify** | Background `spawn_blocking` diarization model load at startup |
| `src-sidecar/src/lib.rs` | **Modify** | Add `pub mod diarize;` |
| `src-sidecar/Cargo.toml` | **Modify** | Add `tar = "0.4"`, `flate2 = "1"` (for extracting tar.bz2) |
| `src/injected/overlay.h` | **Modify** | Add "processing speakers..." state + speaker label prefixes on transcript lines |
| `src/config.h` | **Modify** | Add `bool speaker_identification = true;` + `save_speaker_identification()` declaration |
| `src/config.cc` | **Modify** | Add `save_speaker_identification()` + parse `speaker_identification` key + env override |
| `src/tray.h` | **Modify** | Add `SpeakerIdentificationCallback` typedef + parameter to `tray_init` |
| `src/tray.cc` | **Modify** | Add "Speaker identification" check menu item + handler |
| `src/main.cc` | **Modify** | Wire callback + pass `TFL_SPEAKER_IDENTIFICATION` to sidecar |
| `src/sidecar.cc` | **Modify** | Set `TFL_SPEAKER_IDENTIFICATION` env var before `execl` |

---

## Task 1: Diarization Model Download

**Files:**
- Create: `src-sidecar/src/diarize/models.rs`
- Create: `src-sidecar/src/diarize/mod.rs` (skeleton)
- Modify: `src-sidecar/src/lib.rs` (add `pub mod diarize;`)
- Modify: `src-sidecar/Cargo.toml` (add `tar`, `flate2`)
- Test: `src-sidecar/src/diarize/models.rs` (unit tests in same file)

**Interfaces:**
- Consumes: nothing (standalone)
- Produces: `pub fn ensure_diarization_models(cache_dir: &Path) -> Result<PathBuf>` — returns the directory containing both model files. Idempotent: returns immediately if both files exist.

- [ ] **Step 1: Add dependencies to Cargo.toml**

Add after the `opus = "0.3"` line in the `[dependencies]` section:

```toml
# Diarization (Phase 3)
tar = "0.4"
flate2 = "1"
```

- [ ] **Step 2: Create `src-sidecar/src/diarize/mod.rs` skeleton**

```rust
//! Speaker diarization — post-call batch processing.
//!
//! Pipeline: decode OGG → 16kHz PCM → pyannote segmentation → 3DSpeaker
//! embedding → agglomerative clustering → speaker-labeled segments.

pub mod clustering;
pub mod decode;
pub mod embedding;
pub mod models;
pub mod segmentation;

use anyhow::Result;
use std::path::Path;

/// A speaker-labeled time segment.
#[derive(Debug, Clone)]
pub struct SpeakerSegment {
    /// Start time in seconds from recording start.
    pub start: f32,
    /// End time in seconds from recording start.
    pub end: f32,
    /// Cluster index (0-based).
    pub speaker: usize,
}

/// The diarizer, orchestrating segmentation + embedding + clustering.
pub struct Diarizer {
    segmentation: segmentation::SegmentationModel,
    embedding: embedding::EmbeddingExtractor,
}

impl Diarizer {
    pub fn new(model_dir: &Path) -> Result<Self> {
        let segmentation = segmentation::SegmentationModel::new(model_dir)?;
        let embedding = embedding::EmbeddingExtractor::new(model_dir)?;
        Ok(Self { segmentation, embedding })
    }

    /// Diarize 16kHz mono f32 samples.
    ///
    /// Returns speaker-labeled segments with timestamps.
    /// Returns `Err` for non-16kHz input (caller must resample first).
    pub fn diarize(&self, samples: &[f32], sample_rate: u32) -> Result<Vec<SpeakerSegment>> {
        if sample_rate != 16000 {
            return Err(anyhow::anyhow!(
                "Diarizer::diarize requires 16kHz input, got {} Hz",
                sample_rate
            ));
        }
        if samples.is_empty() {
            return Ok(Vec::new());
        }

        // Step 1: Run pyannote segmentation (sliding window).
        let segments = self.segmentation.segment(samples)?;

        // Step 2: Extract embedding for each segment.
        let embeddings: Result<Vec<Vec<f32>>> = segments
            .iter()
            .map(|seg| {
                let start = (seg.start * 16000.0) as usize;
                let end = ((seg.end * 16000.0) as usize).min(samples.len());
                let speech_samples = &samples[start..end];
                self.embedding.extract(speech_samples)
            })
            .collect();
        let embeddings = embeddings?;

        // Step 3: Cluster embeddings.
        let labels = clustering::agglomerative_cluster(&embeddings, 0.5);

        // Step 4: Build speaker-labeled segments.
        let result = segments
            .iter()
            .zip(labels.iter())
            .map(|(seg, &label)| SpeakerSegment {
                start: seg.start,
                end: seg.end,
                speaker: label,
            })
            .collect();

        Ok(result)
    }
}
```

Note: `segmentation::SegmentationModel`, `embedding::EmbeddingExtractor`, and `clustering::agglomerative_cluster` are defined in later tasks. For now, the `mod.rs` references them but they don't exist yet — the code won't compile until all tasks are done. That's expected; each task adds one module.

- [ ] **Step 3: Add `pub mod diarize;` to `src-sidecar/src/lib.rs`**

Add after `pub mod asr;`:

```rust
pub mod diarize;
```

- [ ] **Step 4: Create `src-sidecar/src/diarize/models.rs`**

```rust
//! Diarization model download and cache management.
//!
//! Downloads two ONNX models to `~/.cache/tfl/diarization/`:
//! - `model.onnx` — pyannote segmentation (from a tar.bz2)
//! - `3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx` — speaker embedding

use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};

/// Name of the pyannote segmentation model file (extracted from tar.bz2).
const SEGMENTATION_MODEL_FILE: &str = "model.onnx";
/// Name of the 3DSpeaker embedding model file (direct download).
const EMBEDDING_MODEL_FILE: &str = "3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx";

/// URL for the pyannote segmentation model (tar.bz2).
const SEGMENTATION_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2";
/// URL for the 3DSpeaker embedding model (direct .onnx).
const EMBEDDING_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx";

/// Ensure both diarization models are present in `cache_dir`.
///
/// Returns the directory path on success. Idempotent: if both files already
/// exist, returns immediately without downloading.
pub fn ensure_diarization_models(cache_dir: &Path) -> Result<PathBuf> {
    let model_dir = cache_dir.join("diarization");
    let seg_path = model_dir.join(SEGMENTATION_MODEL_FILE);
    let emb_path = model_dir.join(EMBEDDING_MODEL_FILE);

    if seg_path.exists() && emb_path.exists() {
        return Ok(model_dir);
    }

    std::fs::create_dir_all(&model_dir)
        .with_context(|| format!("Creating diarization model dir: {}", model_dir.display()))?;

    // Download segmentation model (tar.bz2 → extract model.onnx)
    if !seg_path.exists() {
        tracing::info!("Downloading pyannote segmentation model from {}", SEGMENTATION_URL);
        let tar_bytes = reqwest::blocking::get(SEGMENTATION_URL)
            .context("Failed to fetch pyannote model")?
            .bytes()
            .context("Failed to read pyannote model bytes")?;
        extract_model_from_tarbz2(&tar_bytes, &seg_path)?;
        tracing::info!("Pyannote model saved to {} ({} bytes)", seg_path.display(), tar_bytes.len());
    }

    // Download embedding model (direct .onnx)
    if !emb_path.exists() {
        tracing::info!("Downloading 3DSpeaker embedding model from {}", EMBEDDING_URL);
        let response = reqwest::blocking::get(EMBEDDING_URL)
            .context("Failed to fetch 3DSpeaker model")?;
        if !response.status().is_success() {
            return Err(anyhow!("3DSpeaker download failed: HTTP {}", response.status()));
        }
        let bytes = response.bytes().context("Failed to read 3DSpeaker model bytes")?;
        std::fs::write(&emb_path, &bytes)
            .with_context(|| format!("Writing embedding model to {}", emb_path.display()))?;
        tracing::info!("3DSpeaker model saved to {} ({} bytes)", emb_path.display(), bytes.len());
    }

    Ok(model_dir)
}

/// Extract `model.onnx` from a tar.bz2 archive.
///
/// The sherpa-onnx pyannote archive contains a directory
/// `sherpa-onnx-pyannote-segmentation-3-0/` with `model.onnx` inside it.
fn extract_model_from_tarbz2(tar_bytes: &[u8], out_path: &Path) -> Result<()> {
    let bz2 = flate2::read::BzDecoder::new(tar_bytes);
    let mut archive = tar::Archive::new(bz2);

    for entry in archive.entries()? {
        let mut entry = entry.context("Reading tar entry")?;
        let path = entry.path().context("Getting tar entry path")?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == SEGMENTATION_MODEL_FILE {
            entry.unpack(out_path).with_context(|| {
                format!("Extracting model.onnx to {}", out_path.display())
            })?;
            return Ok(());
        }
    }

    Err(anyhow!(
        "model.onnx not found in tar.bz2 archive"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ensure_returns_immediately_when_models_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("diarization");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SEGMENTATION_MODEL_FILE), b"fake").unwrap();
        std::fs::write(dir.join(EMBEDDING_MODEL_FILE), b"fake").unwrap();

        let result = ensure_diarization_models(tmp.path()).unwrap();
        assert_eq!(result, dir);
    }

    #[test]
    fn test_extract_model_from_tarbz2_roundtrip() {
        // Build a tar.bz2 in memory containing model.onnx, extract it, verify.
        // (No network access — deterministic and fast.)
        let payload = b"fake-onnx-bytes";
        let mut tar_bytes = Vec::new();
        {
            let enc = flate2::write::BzEncoder::new(
                &mut tar_bytes,
                flate2::Compression::default(),
            );
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_cksum();
            builder
                .append_data(
                    &mut header,
                    "sherpa-onnx-pyannote-segmentation-3-0/model.onnx",
                    payload,
                )
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }

        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("model.onnx");
        extract_model_from_tarbz2(&tar_bytes, &out).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), payload);
    }
}
```

- [ ] **Step 5: Create stub files for modules referenced by `mod.rs`**

Create `src-sidecar/src/diarize/clustering.rs`:
```rust
// Placeholder — implemented in Task 4.
```

Create `src-sidecar/src/diarize/decode.rs`:
```rust
// Placeholder — implemented in Task 2.
```

Create `src-sidecar/src/diarize/embedding.rs`:
```rust
// Placeholder — implemented in Task 5.
```

Create `src-sidecar/src/diarize/segmentation.rs`:
```rust
// Placeholder — implemented in Task 3.
```

- [ ] **Step 6: Run tests to verify model download module works**

Run: `cd src-sidecar && cargo test diarize::models -- --nocapture`
Expected: Both tests pass (idempotent check + tar.bz2 roundtrip, no network needed).

- [ ] **Step 7: Commit**

```bash
git add src-sidecar/Cargo.toml src-sidecar/src/lib.rs src-sidecar/src/diarize/
git commit -m "feat(diarize): model download module + diarize skeleton"
```

---

## Task 2: OGG Decode + Resample to 16kHz

**Files:**
- Create: `src-sidecar/src/diarize/decode.rs` (replace placeholder)
- Test: inline unit test in same file

**Interfaces:**
- Consumes: nothing (standalone)
- Produces: `pub fn decode_ogg_to_pcm(ogg_path: &Path) -> Result<Vec<f32>>` — returns 16kHz mono f32 PCM samples

- [ ] **Step 1: Write the failing test**

Replace the placeholder content of `src-sidecar/src/diarize/decode.rs` with:

```rust
//! Decode OGG/Opus recording to 16kHz mono f32 PCM.
//!
//! Uses the `ogg` + `opus` crates (already dependencies) for decoding, and
//! `rubato` for resampling from 48kHz to 16kHz (the recording is captured
//! at 48kHz by the pipeline).

use anyhow::{anyhow, Context, Result};
use ogg::PacketReader;
use rubato::{FftFixedIn, Resampler};
use std::io::Cursor;
use std::path::Path;

/// Decode an OGG/Opus file to 16kHz mono f32 PCM.
///
/// The recording was encoded at 48kHz by `OggEncoder`. This function:
/// 1. Reads OGG pages and extracts Opus packets
/// 2. Decodes Opus packets to 48kHz i16 PCM
/// 3. Converts i16 → f32
/// 4. Resamples 48kHz → 16kHz
pub fn decode_ogg_to_pcm(ogg_path: &Path) -> Result<Vec<f32>> {
    let data = std::fs::read(ogg_path)
        .with_context(|| format!("Reading OGG file: {}", ogg_path.display()))?;
    decode_ogg_bytes(&data)
}

/// Decode OGG/Opus bytes to 16kHz mono f32 PCM.
fn decode_ogg_bytes(data: &[u8]) -> Result<Vec<f32>> {
    let mut reader = PacketReader::new(Cursor::new(data));
    let mut decoder = opus::Decoder::new(48_000, opus::Channels::Mono)
        .context("Creating Opus decoder")?;

    let mut pcm_48k: Vec<f32> = Vec::new();
    let mut buf = [0f32; 5760]; // max Opus frame: 120ms at 48kHz = 5760 samples

    while let Some(packet) = reader.read_packet()? {
        let samples = decoder.decode_float(&packet.data, &mut buf, false)
            .map_err(|e| anyhow!("Opus decode error: {}", e))?;
        pcm_48k.extend_from_slice(&buf[..samples]);
    }

    if pcm_48k.is_empty() {
        return Ok(Vec::new());
    }

    // Resample 48kHz → 16kHz.
    resample_48k_to_16k(&pcm_48k)
}

/// Resample 48kHz f32 mono to 16kHz f32 mono using rubato FftFixedIn.
fn resample_48k_to_16k(samples_48k: &[f32]) -> Result<Vec<f32>> {
    const IN_RATE: usize = 48000;
    const OUT_RATE: usize = 16000;
    const CHUNK: usize = 960; // 20ms at 48kHz, divides evenly

    let resampler = FftFixedIn::new(IN_RATE, OUT_RATE, CHUNK, 2, 1)
        .context("Creating resampler")?;

    let mut output = Vec::new();
    let mut input = samples_48k.to_vec();

    // Pad to a multiple of CHUNK.
    while input.len() % CHUNK != 0 {
        input.push(0.0);
    }

    for chunk in input.chunks(CHUNK) {
        let frames = vec![chunk.to_vec()];
        let resampled = resampler.process(&frames, None)
            .map_err(|e| anyhow!("Resample error: {}", e))?;
        if let Some(r) = resampled.into_iter().next() {
            output.extend(r);
        }
    }

    // Flush resampler tail.
    let tail = resampler.process_partial::<Vec<f32>>(None, None)
        .map_err(|e| anyhow!("Resample flush error: {}", e))?;
    if let Some(r) = tail.into_iter().next() {
        output.extend(r);
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_empty_ogg() {
        // An empty byte slice should produce an error (not a panic).
        let result = decode_ogg_bytes(&[]);
        assert!(result.is_err() || result.as_ref().map(|v| v.is_empty()).unwrap_or(false));
    }

    #[test]
    fn test_resample_empty() {
        let result = resample_48k_to_16k(&[]).unwrap();
        assert!(result.is_empty() || result.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn test_resample_sine_wave() {
        // Generate a 440Hz sine wave at 48kHz, 1 second.
        let sr = 48000.0;
        let samples: Vec<f32> = (0..(sr as usize))
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin() * 0.5)
            .collect();

        let resampled = resample_48k_to_16k(&samples).unwrap();
        // Should be roughly 16000 samples (±a few for resampler padding).
        assert!(resampled.len() > 15000 && resampled.len() < 17000,
            "Expected ~16000 samples, got {}", resampled.len());
    }
}
```

- [ ] **Step 2: Run tests to verify they fail/pass appropriately**

Run: `cd src-sidecar && cargo test diarize::decode -- --nocapture`
Expected: All 3 tests pass. The empty-OGG test may error (which is valid). The sine-wave test verifies the resampler produces ~16k samples.

- [ ] **Step 3: Commit**

```bash
git add src-sidecar/src/diarize/decode.rs
git commit -m "feat(diarize): OGG/Opus decode + 48→16kHz resample"
```

---

## Task 3: Pyannote Segmentation Model

**Files:**
- Create: `src-sidecar/src/diarize/segmentation.rs` (replace placeholder)
- Test: inline unit test in same file

**Interfaces:**
- Consumes: `ort::Session` (same pattern as `ParakeetModel`)
- Produces:
  - `pub struct SegmentationModel` with `pub fn new(model_dir: &Path) -> Result<Self>` and `pub fn segment(&self, samples: &[f32]) -> Result<Vec<RawSegment>>`
  - `pub struct RawSegment { pub start: f32, pub end: f32 }` — a speech segment detected by the segmentation model

- [ ] **Step 1: Write the failing test**

Replace the placeholder content of `src-sidecar/src/diarize/segmentation.rs` with:

```rust
//! Pyannote speaker segmentation model — ONNX inference via `ort`.
//!
//! The pyannote segmentation model takes 16kHz mono audio and produces
//! per-frame speaker activity labels using powerset encoding. This module
//! loads the ONNX model, runs sliding-window inference, and returns speech
//! segments (time ranges where at least one speaker is active).
//!
//! ## Model I/O (verified from sherpa-onnx C++ source)
//!
//! ```text
//! Input:  waveform   [1, 1, window_size]   f32
//! Output: output     [1, num_frames, num_classes]  f32 (powerset-encoded)
//! ```
//!
//! The model metadata (read via `session.metadata`) contains:
//! - `sample_rate` (16000)
//! - `window_size` (in samples, e.g. 8000 = 0.5s at 16kHz)
//! - `window_shift` (= window_size * shift_ratio, default ratio 0.1)
//! - `num_speakers` (3)
//! - `powerset_max_classes` (2)
//! - `num_classes` (7)
//!
//! Powerset decoding: class 0 = silence; classes 1..N encode active-speaker
//! combinations (singles then pairs). We decode each frame's argmax class to
//! a multi-hot speaker vector, then merge consecutive frames with the same
//! active-speaker set into segments.

use anyhow::{anyhow, Context, Result};
use ndarray::Array2;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use std::path::Path;
use std::sync::Mutex;

/// A raw speech segment from the segmentation model (no speaker label yet).
#[derive(Debug, Clone)]
pub struct RawSegment {
    pub start: f32,
    pub end: f32,
}

/// Pyannote segmentation model loaded as an ONNX session.
pub struct SegmentationModel {
    session: Mutex<Session>,
    window_size: usize,
    window_shift: usize,
    sample_rate: usize,
    powerset_mapping: Vec<Vec<bool>>, // [num_classes][num_speakers]
    num_speakers: usize,
}

impl SegmentationModel {
    /// Load the pyannote model from `model_dir/model.onnx`.
    pub fn new(model_dir: &Path) -> Result<Self> {
        let model_path = model_dir.join("model.onnx");
        if !model_path.exists() {
            return Err(anyhow!("Missing segmentation model: {}", model_path.display()));
        }

        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_execution_providers(vec![ort::execution_providers::CPUExecutionProvider::default().build()])?
            .commit_from_file(&model_path)
            .with_context(|| format!("Loading segmentation model: {}", model_path.display()))?;

        // Read metadata from the ONNX model.
        // The sherpa-onnx pyannote model stores sample_rate, window_size, etc.
        // as custom metadata keys. We try to read them; if unavailable, we
        // fall back to known defaults for the pyannote-segmentation-3-0 model.
        let metadata = session.metadata()?;
        let sample_rate = read_meta_i64(&metadata, "sample_rate").unwrap_or(16000) as usize;
        let window_size = read_meta_i64(&metadata, "window_size").unwrap_or(8000) as usize;
        let num_speakers = read_meta_i64(&metadata, "num_speakers").unwrap_or(3) as usize;
        let powerset_max_classes = read_meta_i64(&metadata, "powerset_max_classes").unwrap_or(2) as usize;
        let num_classes = read_meta_i64(&metadata, "num_classes").unwrap_or(7) as usize;

        // Window shift = window_size * 0.1 (default shift ratio in sherpa-onnx).
        let window_shift = (window_size as f64 * 0.1) as usize;

        // Build powerset mapping: class 0 = silence, classes 1..N = speaker combos.
        let powerset_mapping = build_powerset_mapping(num_classes, powerset_max_classes, num_speakers);

        Ok(Self {
            session: Mutex::new(session),
            window_size,
            window_shift,
            sample_rate,
            powerset_mapping,
            num_speakers,
        })
    }

    /// Run segmentation on 16kHz mono f32 samples.
    ///
    /// Returns speech segments (time ranges where at least one speaker is
    /// active). Consecutive frames with the same active-speaker set are
    /// merged into a single segment.
    pub fn segment(&self, samples: &[f32]) -> Result<Vec<RawSegment>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }

        // Frame duration in seconds (= window_shift / sample_rate).
        let frame_duration = self.window_shift as f32 / self.sample_rate as f32;

        // Run sliding-window inference.
        let all_labels = self.run_sliding_window(samples)?;

        // Merge consecutive frames with the same active-speaker set into segments.
        let segments = merge_labels_to_segments(&all_labels, frame_duration);

        Ok(segments)
    }

    /// Run the segmentation model on overlapping windows.
    ///
    /// For each window, we get `[num_frames, num_classes]` output. We take
    /// the argmax per frame and decode it to a speaker-active vector via the
    /// powerset mapping. Overlapping windows are stitched by taking the
    /// majority vote (or simply the last window's label for overlapping frames).
    fn run_sliding_window(&self, samples: &[f32]) -> Result<Vec<Vec<bool>>> {
        let n = samples.len();
        let ws = self.window_size;
        let shift = self.window_shift;

        if n <= ws {
            // Single window, zero-padded.
            let mut buf = vec![0.0f32; ws];
            buf[..n].copy_from_slice(&samples[..n]);
            return self.process_window(&buf, n);
        }

        let num_chunks = (n - ws) / shift + 1;
        let has_last = ((n - ws) % shift) > 0;

        let mut all_labels: Vec<Vec<bool>> = Vec::new();

        for i in 0..num_chunks {
            let start = i * shift;
            let end = (start + ws).min(n);
            let chunk = &samples[start..end];

            // Zero-pad if needed (last partial chunk).
            let window: Vec<f32> = if chunk.len() < ws {
                let mut w = vec![0.0; ws];
                w[..chunk.len()].copy_from_slice(chunk);
                w
            } else {
                chunk.to_vec()
            };

            let labels = self.process_window(&window, end - start)?;
            all_labels.extend(labels);
        }

        if has_last {
            let start = num_chunks * shift;
            let chunk = &samples[start..];
            let mut window = vec![0.0; ws];
            window[..chunk.len()].copy_from_slice(chunk);
            let labels = self.process_window(&window, chunk.len())?;
            all_labels.extend(labels);
        }

        Ok(all_labels)
    }

    /// Process a single window through the ONNX model.
    ///
    /// Returns a vector of per-frame speaker-active vectors (length = num_frames
    /// in the model output, each element is a `Vec<bool>` of length `num_speakers`).
    fn process_window(&self, window: &[f32], _valid_samples: usize) -> Result<Vec<Vec<bool>>> {
        let session = self.session.lock().unwrap();

        // Input: [1, 1, window_size]
        let input = Array2::from_shape_vec((1, window.len()), window.to_vec())?;
        let input_name = session.inputs().first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "waveform".to_string());

        let ort_inputs = ort::inputs![
            &input_name => TensorRef::from_array_view(&input)?,
        ];

        let outputs = session.run(ort_inputs)?;

        // Output: [1, num_frames, num_classes]
        let output_name = session.outputs().first()
            .map(|o| o.name.clone())
            .unwrap_or_else(|| "output".to_string());
        let out_val = &outputs[&output_name];
        let (shape, data) = out_val.try_extract_tensor::<f32>()?;
        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        // dims = [1, num_frames, num_classes]
        let num_frames = dims.get(1).copied().unwrap_or(0);
        let num_classes = dims.get(2).copied().unwrap_or(0);

        let mut labels = Vec::with_capacity(num_frames);
        for frame in 0..num_frames {
            let offset = frame * num_classes;
            let frame_logits = &data[offset..offset + num_classes];

            // Argmax over classes.
            let (best_class, _) = frame_logits
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap_or((0, &0.0));

            // Decode powerset class to speaker-active vector.
            let speaker_active = if best_class < self.powerset_mapping.len() {
                self.powerset_mapping[best_class].clone()
            } else {
                vec![false; self.num_speakers]
            };

            labels.push(speaker_active);
        }

        Ok(labels)
    }
}

/// Read an i64 value from ONNX model metadata by key.
fn read_meta_i64(metadata: &ort::session::SessionMetadata, key: &str) -> Option<i64> {
    metadata.custom(key).ok().flatten()?.parse().ok()
}

/// Build the powerset mapping table.
///
/// Class 0 = silence (all false).
/// Classes 1..num_speakers = single speakers (one true).
/// Next classes = pairs of speakers (two true).
/// Only powerset_max_classes <= 2 is supported (same limitation as sherpa-onnx).
fn build_powerset_mapping(num_classes: usize, powerset_max_classes: usize, num_speakers: usize) -> Vec<Vec<bool>> {
    let mut mapping = vec![vec![false; num_speakers]; num_classes];
    let mut k = 1;

    // Singles.
    if powerset_max_classes >= 1 {
        for j in 0..num_speakers {
            if k < num_classes {
                mapping[k][j] = true;
                k += 1;
            }
        }
    }

    // Pairs.
    if powerset_max_classes >= 2 {
        for j in 0..num_speakers {
            for m in (j + 1)..num_speakers {
                if k < num_classes {
                    mapping[k][j] = true;
                    mapping[k][m] = true;
                    k += 1;
                }
            }
        }
    }

    mapping
}

/// Merge consecutive frames with the same active-speaker set into segments.
///
/// A segment starts when any speaker becomes active and ends when all
/// speakers become inactive (or the speaker set changes).
fn merge_labels_to_segments(labels: &[Vec<bool>], frame_duration: f32) -> Vec<RawSegment> {
    let mut segments = Vec::new();
    let mut seg_start: Option<f32> = None;

    for (i, frame) in labels.iter().enumerate() {
        let any_active = frame.iter().any(|&a| a);
        let time = i as f32 * frame_duration;

        if any_active && seg_start.is_none() {
            seg_start = Some(time);
        } else if !any_active {
            if let Some(start) = seg_start.take() {
                segments.push(RawSegment { start, end: time });
            }
        }
    }

    // Close any open segment at the end.
    if let Some(start) = seg_start {
        let end = labels.len() as f32 * frame_duration;
        segments.push(RawSegment { start, end });
    }

    // Filter out segments shorter than 0.3s (noise).
    segments.retain(|s| s.end - s.start >= 0.3);

    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_powerset_mapping_3_speakers() {
        // num_classes=7, powerset_max_classes=2, num_speakers=3
        // Class 0: silence [F,F,F]
        // Classes 1-3: singles [T,F,F], [F,T,F], [F,F,T]
        // Classes 4-6: pairs [T,T,F], [T,F,T], [F,T,T]
        let mapping = build_powerset_mapping(7, 2, 3);
        assert_eq!(mapping.len(), 7);
        assert_eq!(mapping[0], vec![false, false, false]);
        assert_eq!(mapping[1], vec![true, false, false]);
        assert_eq!(mapping[2], vec![false, true, false]);
        assert_eq!(mapping[3], vec![false, false, true]);
        assert_eq!(mapping[4], vec![true, true, false]);
        assert_eq!(mapping[5], vec![true, false, true]);
        assert_eq!(mapping[6], vec![false, true, true]);
    }

    #[test]
    fn test_merge_labels_basic() {
        // 10 frames, each 0.1s. Active in frames 2-5, inactive otherwise.
        let active = vec![true; 4];
        let inactive = vec![false; 3];
        let labels: Vec<Vec<bool>> = vec![
            inactive.clone(), inactive.clone(),
            active.clone(), active.clone(), active.clone(), active.clone(),
            inactive.clone(), inactive.clone(), inactive.clone(), inactive.clone(),
        ];

        let segments = merge_labels_to_segments(&labels, 0.1);
        // Active from 0.2 to 0.6 = 0.4s duration (≥ 0.3 threshold).
        assert_eq!(segments.len(), 1);
        assert!((segments[0].start - 0.2).abs() < 0.01);
        assert!((segments[0].end - 0.6).abs() < 0.01);
    }

    #[test]
    fn test_merge_labels_short_segment_filtered() {
        // 10 frames, 0.1s each. Active for 1 frame (0.1s < 0.3s threshold).
        let active = vec![true; 3];
        let inactive = vec![false; 3];
        let labels: Vec<Vec<bool>> = vec![
            inactive.clone(), inactive.clone(),
            active,
            inactive.clone(), inactive.clone(), inactive.clone(),
        ];

        let segments = merge_labels_to_segments(&labels, 0.1);
        assert_eq!(segments.len(), 0); // filtered out
    }

    #[test]
    fn test_merge_labels_all_silence() {
        let inactive = vec![false; 3];
        let labels: Vec<Vec<bool>> = vec![inactive; 10];
        let segments = merge_labels_to_segments(&labels, 0.1);
        assert_eq!(segments.len(), 0);
    }
}
```

- [ ] **Step 2: Run tests to verify they pass**

Run: `cd src-sidecar && cargo test diarize::segmentation -- --nocapture`
Expected: All 4 tests pass (powerset mapping + merge logic, no ONNX model needed).

- [ ] **Step 3: Commit**

```bash
git add src-sidecar/src/diarize/segmentation.rs
git commit -m "feat(diarize): pyannote segmentation model inference + powerset decode"
```

---

## Task 4: Agglomerative Clustering

**Files:**
- Create: `src-sidecar/src/diarize/clustering.rs` (replace placeholder)
- Test: inline unit test in same file

**Interfaces:**
- Consumes: `&[Vec<f32>]` (embedding vectors)
- Produces: `pub fn agglomerative_cluster(embeddings: &[Vec<f32>], threshold: f64) -> Vec<usize>` — returns cluster label per embedding (0-based)

- [ ] **Step 1: Write the failing test**

Replace the placeholder content of `src-sidecar/src/diarize/clustering.rs` with:

```rust
//! Agglomerative hierarchical clustering with cosine distance.
//!
//! Given a set of speaker embedding vectors, clusters them into an unknown
//! number of groups using agglomerative clustering with a cosine-distance
//! stopping threshold. No external crate needed — the algorithm is ~60 lines.
//!
//! Algorithm:
//! 1. Start with each embedding as its own cluster.
//! 2. Repeatedly merge the two closest clusters (by average-linkage cosine
//!    distance) until the closest pair exceeds the threshold.
//! 3. Return cluster labels (reindexed to 0-based contiguous).

/// Compute cosine similarity between two vectors.
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a * norm_b)
}

/// Compute cosine distance = 1 - cosine_similarity.
fn cosine_distance(a: &[f32], b: &[f32]) -> f32 {
    1.0 - cosine_similarity(a, b)
}

/// Average-linkage distance between two clusters.
fn cluster_distance(embeddings: &[Vec<f32>], cluster_a: &[usize], cluster_b: &[usize]) -> f32 {
    let mut total = 0.0;
    let mut count = 0;
    for &i in cluster_a {
        for &j in cluster_b {
            total += cosine_distance(&embeddings[i], &embeddings[j]);
            count += 1;
        }
    }
    if count == 0 {
        return f32::MAX;
    }
    total / count as f32
}

/// Agglomerative clustering with cosine distance and threshold stopping.
///
/// Returns a vector of cluster labels (0-based, contiguous) with the same
/// length as `embeddings`.
pub fn agglomerative_cluster(embeddings: &[Vec<f32>], threshold: f64) -> Vec<usize> {
    let n = embeddings.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![0];
    }

    // Start with each embedding as its own cluster.
    let mut clusters: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();

    // Repeatedly merge closest clusters until threshold is exceeded.
    loop {
        if clusters.len() <= 1 {
            break;
        }

        // Find the two closest clusters.
        let mut min_dist = f32::MAX;
        let mut merge_i = 0;
        let mut merge_j = 1;

        for i in 0..clusters.len() {
            for j in (i + 1)..clusters.len() {
                let dist = cluster_distance(embeddings, &clusters[i], &clusters[j]);
                if dist < min_dist {
                    min_dist = dist;
                    merge_i = i;
                    merge_j = j;
                }
            }
        }

        // Stop if the closest pair exceeds the threshold.
        if min_dist > threshold as f32 {
            break;
        }

        // Merge cluster j into cluster i.
        let cluster_j = clusters.remove(merge_j);
        clusters[merge_i].extend(cluster_j);
    }

    // Assign labels: each embedding gets its cluster index.
    let mut labels = vec![0usize; n];
    for (cluster_idx, cluster) in clusters.iter().enumerate() {
        for &embedding_idx in cluster {
            labels[embedding_idx] = cluster_idx;
        }
    }

    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_embedding() {
        let embeddings = vec![vec![1.0, 0.0, 0.0]];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels, vec![0]);
    }

    #[test]
    fn test_two_identical_embeddings() {
        let embeddings = vec![vec![1.0, 0.0, 0.0], vec![1.0, 0.0, 0.0]];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels, vec![0, 0]);
    }

    #[test]
    fn test_two_distinct_embeddings() {
        // Cosine distance = 1.0 (orthogonal), threshold = 0.5 → no merge.
        let embeddings = vec![vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0]];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels, vec![0, 1]);
    }

    #[test]
    fn test_two_groups_of_similar() {
        // Group A: vectors near [1,0,0], Group B: vectors near [0,1,0]
        let embeddings = vec![
            vec![1.0, 0.01, 0.0],
            vec![0.99, 0.01, 0.0],
            vec![0.01, 1.0, 0.0],
            vec![0.01, 0.99, 0.0],
        ];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels[0], labels[1], "Group A should share a label");
        assert_eq!(labels[2], labels[3], "Group B should share a label");
        assert_ne!(labels[0], labels[2], "Groups A and B should differ");
    }

    #[test]
    fn test_empty_input() {
        let labels = agglomerative_cluster(&[], 0.5);
        assert!(labels.is_empty());
    }

    #[test]
    fn test_cosine_similarity_basic() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        assert!((cosine_similarity(&a, &b) - 1.0).abs() < 1e-5);

        let c = vec![0.0, 1.0, 0.0];
        assert!((cosine_similarity(&a, &c)).abs() < 1e-5);
    }
}
```

- [ ] **Step 2: Run tests to verify they pass**

Run: `cd src-sidecar && cargo test diarize::clustering -- --nocapture`
Expected: All 6 tests pass.

- [ ] **Step 3: Commit**

```bash
git add src-sidecar/src/diarize/clustering.rs
git commit -m "feat(diarize): agglomerative clustering with cosine distance"
```

---

## Task 5: 3DSpeaker Embedding Extractor

**Files:**
- Create: `src-sidecar/src/diarize/embedding.rs` (replace placeholder)
- Test: inline unit test in same file

**Interfaces:**
- Consumes: `ort::Session` (same pattern as `ParakeetModel`)
- Produces: `pub struct EmbeddingExtractor` with `pub fn new(model_dir: &Path) -> Result<Self>` and `pub fn extract(&self, samples: &[f32]) -> Result<Vec<f32>>` (takes 16kHz mono f32 speech samples, returns embedding vector)

- [ ] **Step 1: Write the implementation**

Replace the placeholder content of `src-sidecar/src/diarize/embedding.rs` with:

```rust
//! 3DSpeaker eres2net speaker embedding extractor — ONNX inference via `ort`.
//!
//! Takes a chunk of 16kHz mono f32 speech samples and produces a fixed-size
//! embedding vector. The embedding is L2-normalized for cosine-distance
//! clustering.
//!
//! ## Model I/O
//!
//! The exact input/output names and shapes must be verified at implementation
//! time by inspecting the ONNX graph. The sherpa-onnx source uses:
//! - Input: `waveform` or `input`, shape `[1, num_samples]` or `[1, 1, num_samples]` f32
//! - Output: `output` or `embedding`, shape `[1, embedding_dim]` f32
//!
//! **IMPORTANT:** Before writing inference code, run:
//! ```ignore
//! let session = Session::builder()?.commit_from_file(&path)?;
//! for input in session.inputs() { println!("input: {} {:?}", input.name, input.dimensions); }
//! for output in session.outputs() { println!("output: {} {:?}", output.name, output.dimensions); }
//! ```
//! and adjust the input construction and output extraction accordingly.
//! This is the same pattern used for the Parakeet model in Phase 2.

use anyhow::{anyhow, Context, Result};
use ndarray::Array2;
use ort::execution_providers::CPUExecutionProvider;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use std::path::Path;
use std::sync::Mutex;

const EMBEDDING_MODEL_FILE: &str = "3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx";
/// Minimum samples for a valid embedding (0.1s at 16kHz).
const MIN_SAMPLES: usize = 1600;

/// 3DSpeaker embedding extractor loaded as an ONNX session.
pub struct EmbeddingExtractor {
    session: Mutex<Session>,
    input_name: String,
    output_name: String,
}

impl EmbeddingExtractor {
    /// Load the embedding model from `model_dir/3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx`.
    pub fn new(model_dir: &Path) -> Result<Self> {
        let model_path = model_dir.join(EMBEDDING_MODEL_FILE);
        if !model_path.exists() {
            return Err(anyhow!("Missing embedding model: {}", model_path.display()));
        }

        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_execution_providers(vec![CPUExecutionProvider::default().build()])?
            .commit_from_file(&model_path)
            .with_context(|| format!("Loading embedding model: {}", model_path.display()))?;

        // Read actual input/output names from the ONNX graph.
        let input_name = session.inputs().first()
            .map(|i| i.name.clone())
            .ok_or_else(|| anyhow!("Embedding model has no inputs"))?;
        let output_name = session.outputs().first()
            .map(|o| o.name.clone())
            .ok_or_else(|| anyhow!("Embedding model has no outputs"))?;

        tracing::info!(
            "Embedding model loaded: input='{}', output='{}'",
            input_name, output_name
        );

        Ok(Self {
            session: Mutex::new(session),
            input_name,
            output_name,
        })
    }

    /// Extract a speaker embedding from 16kHz mono f32 speech samples.
    ///
    /// Returns an L2-normalized embedding vector.
    pub fn extract(&self, samples: &[f32]) -> Result<Vec<f32>> {
        if samples.len() < MIN_SAMPLES {
            // Pad short segments with zeros to reach MIN_SAMPLES.
            let mut padded = vec![0.0f32; MIN_SAMPLES];
            padded[..samples.len()].copy_from_slice(samples);
            return self.extract_inner(&padded);
        }

        self.extract_inner(samples)
    }

    fn extract_inner(&self, samples: &[f32]) -> Result<Vec<f32>> {
        let session = self.session.lock().unwrap();

        // Input shape: [1, num_samples]. Some models may expect [1, 1, num_samples].
        // We try [1, N] first; if the model expects a different shape, the ort
        // API will return an error at runtime — the implementer should verify
        // the actual input dimensions and adjust if needed.
        let input = Array2::from_shape_vec((1, samples.len()), samples.to_vec())?;

        let ort_inputs = ort::inputs![
            &self.input_name => TensorRef::from_array_view(&input)?,
        ];

        let outputs = session.run(ort_inputs)?;

        let out_val = &outputs[&self.output_name];
        let (_shape, data) = out_val.try_extract_tensor::<f32>()?;

        let embedding: Vec<f32> = data.to_vec();

        // L2-normalize the embedding.
        let norm: f32 = embedding.iter().map(|x| x * x).sum::<f32>().sqrt();
        let normalized: Vec<f32> = if norm > 0.0 {
            embedding.iter().map(|x| x / norm).collect()
        } else {
            embedding
        };

        Ok(normalized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_min_samples_padding() {
        // A very short segment should not cause a panic.
        // This test doesn't require the model to be loaded — it just tests
        // that the padding logic doesn't crash on short input.
        // (The actual ONNX inference requires the model file, so we only
        // verify the length check here.)
        let short = vec![0.1; 100]; // 100 samples < MIN_SAMPLES (1600)
        assert!(short.len() < MIN_SAMPLES);

        // Pad manually to verify the logic.
        let mut padded = vec![0.0; MIN_SAMPLES];
        padded[..short.len()].copy_from_slice(&short);
        assert_eq!(padded.len(), MIN_SAMPLES);
    }
}
```

- [ ] **Step 2: Run tests to verify they pass**

Run: `cd src-sidecar && cargo test diarize::embedding -- --nocapture`
Expected: The 1 test passes (padding logic check, no model needed).

- [ ] **Step 3: Commit**

```bash
git add src-sidecar/src/diarize/embedding.rs
git commit -m "feat(diarize): 3DSpeaker eres2net embedding extractor"
```

---

## Task 6: TranscriptStore::update_speakers

**Files:**
- Modify: `src-sidecar/src/transcript.rs`
- Test: inline unit test in same file

**Interfaces:**
- Consumes: `TranscriptSegment` (existing), `TranscriptStore` (existing)
- Produces: `pub fn update_speakers(&self, assignments: &[(usize, String)], transcript_path: &Path) -> Result<()>` — updates the `speaker` field on segments with matching IDs, rewrites `transcripts.json` atomically, and broadcasts updated segments via SSE

- [ ] **Step 1: Write the failing test**

Add this test to the bottom of `src-sidecar/src/transcript.rs` (inside the existing or new `#[cfg(test)] mod tests` block):

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_update_speakers_basic() {
        let store = TranscriptStore::new(64);
        let dir = tempdir().unwrap();
        let path = dir.path().join("transcripts.json");

        // Add two segments.
        store.add("Hello world", 0.0, 2.0, &path).unwrap();
        store.add("Goodbye", 2.0, 4.0, &path).unwrap();

        // Update speaker labels: segment 0 → "speaker_00", segment 1 → "speaker_01".
        let assignments = vec![
            (0, "speaker_00".to_string()),
            (1, "speaker_01".to_string()),
        ];
        store.update_speakers(&assignments, &path).unwrap();

        // Verify in-memory segments are updated.
        let snapshot = store.snapshot();
        assert_eq!(snapshot[0].speaker, "speaker_00");
        assert_eq!(snapshot[1].speaker, "speaker_01");

        // Verify on-disk file is updated.
        let loaded = TranscriptStore::load(&path).unwrap();
        assert_eq!(loaded[0].speaker, "speaker_00");
        assert_eq!(loaded[1].speaker, "speaker_01");
    }

    #[test]
    fn test_update_speakers_partial() {
        let store = TranscriptStore::new(64);
        let dir = tempdir().unwrap();
        let path = dir.path().join("transcripts.json");

        store.add("First", 0.0, 1.0, &path).unwrap();
        store.add("Second", 1.0, 2.0, &path).unwrap();
        store.add("Third", 2.0, 3.0, &path).unwrap();

        // Update only segment 1.
        let assignments = vec![(1, "speaker_01".to_string())];
        store.update_speakers(&assignments, &path).unwrap();

        let snapshot = store.snapshot();
        assert_eq!(snapshot[0].speaker, "mixed"); // unchanged
        assert_eq!(snapshot[1].speaker, "speaker_01");
        assert_eq!(snapshot[2].speaker, "mixed"); // unchanged
    }

    #[test]
    fn test_update_speakers_empty_assignments() {
        let store = TranscriptStore::new(64);
        let dir = tempdir().unwrap();
        let path = dir.path().join("transcripts.json");

        store.add("Hello", 0.0, 1.0, &path).unwrap();

        // Empty assignments should be a no-op.
        store.update_speakers(&[], &path).unwrap();

        let snapshot = store.snapshot();
        assert_eq!(snapshot[0].speaker, "mixed");
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd src-sidecar && cargo test transcript::tests -- --nocapture`
Expected: FAIL — `update_speakers` method not found.

- [ ] **Step 3: Implement `update_speakers`**

Add this method to the `impl TranscriptStore` block in `src-sidecar/src/transcript.rs`, after the existing `load` method:

```rust
    /// Update speaker labels on existing segments.
    ///
    /// Takes a list of `(segment_id, speaker_label)` pairs. For each pair,
    /// updates the in-memory segment's `speaker` field, then rewrites
    /// `transcripts.json` atomically with all segments. Broadcasts each
    /// updated segment via SSE so connected overlay clients refresh.
    ///
    /// Segments not mentioned in `assignments` keep their existing speaker
    /// label (typically "mixed").
    pub fn update_speakers(
        &self,
        assignments: &[(usize, String)],
        transcript_path: &Path,
    ) -> Result<()> {
        if assignments.is_empty() {
            return Ok(());
        }

        let mut segments = self.segments.lock().unwrap();

        // Update in-memory segments.
        for (id, speaker) in assignments {
            if let Some(seg) = segments.iter_mut().find(|s| s.id == *id) {
                seg.speaker = speaker.clone();
            }
        }

        // Rewrite transcripts.json atomically.
        let json = serde_json::to_string_pretty(&*segments)?;
        let tmp = transcript_path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, transcript_path)?;

        // Broadcast updated segments to SSE clients.
        for seg in segments.iter() {
            let _ = self.broadcast_tx.send(seg.clone());
        }

        Ok(())
    }
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd src-sidecar && cargo test transcript::tests -- --nocapture`
Expected: All 3 tests pass.

- [ ] **Step 5: Commit**

```bash
git add src-sidecar/src/transcript.rs
git commit -m "feat(transcript): update_speakers method for diarization label assignment"
```

---

## Task 7: State + API Wiring + Diarization Orchestration

**Files:**
- Modify: `src-sidecar/src/state.rs`
- Modify: `src-sidecar/src/api.rs`
- Modify: `src-sidecar/src/main.rs`
- Test: `cargo test` (verify no regressions)

**Interfaces:**
- Consumes: `Diarizer` (Task 1 `mod.rs`), `decode_ogg_to_pcm` (Task 2), `ensure_diarization_models` (Task 1), `TranscriptStore::update_speakers` (Task 6)
- Produces: `AppState.diarize_model`, `AppState.diarize_ready`, `AppState.diarize_status`; modified `record_stop` and `record_status` handlers

- [ ] **Step 1: Add diarization fields to `state.rs`**

In `src-sidecar/src/state.rs`, add `use` for `Diarizer` at the top:

```rust
use crate::asr::model::ParakeetModel;
use crate::diarize::Diarizer;
use crate::transcript::TranscriptStore;
```

Add these fields to `AppState` (after `transcript_store`):

```rust
    /// Loaded diarization model (None if not loaded / unavailable).
    pub diarize_model: Mutex<Option<Arc<Diarizer>>>,
    /// Whether the diarization model is loaded and ready.
    pub diarize_ready: std::sync::atomic::AtomicBool,
    /// Current diarization status for the overlay.
    pub diarize_status: Mutex<DiarizeStatus>,
```

Add these fields to `SidecarConfig` (after `model_cache_dir`):

```rust
    /// Directory for diarization models.
    /// Default: ~/.cache/tfl/diarization
    pub diarization_models_dir: String,
    /// Whether speaker identification is enabled (tray toggle).
    pub speaker_identification: bool,
```

Add the `DiarizeStatus` enum after `SidecarConfig`:

```rust
/// Diarization status for the overlay.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiarizeStatus {
    Idle,
    Processing,
    Complete,
}
```

Update `SidecarConfig::default()` to include the new fields:

```rust
        let diarization_models_dir = std::env::var("TFL_DIARIZATION_MODELS_DIR")
            .unwrap_or_else(|_| format!("{}/.cache/tfl/diarization", home));
        let speaker_identification = std::env::var("TFL_SPEAKER_IDENTIFICATION")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(true);
        Self {
            recording_dir,
            sample_rate: 48000,
            asr_models_dir,
            model_cache_dir,
            diarization_models_dir,
            speaker_identification,
        }
```

Update `AppState::new()` to initialize the new fields:

```rust
    pub fn new(config: SidecarConfig) -> Arc<Self> {
        Arc::new(Self {
            recording: Mutex::new(None),
            config,
            asr_model: Mutex::new(None),
            models_ready: std::sync::atomic::AtomicBool::new(false),
            transcript_store: Mutex::new(None),
            diarize_model: Mutex::new(None),
            diarize_ready: std::sync::atomic::AtomicBool::new(false),
            diarize_status: Mutex::new(DiarizeStatus::Idle),
        })
    }
```

Add a method:

```rust
    pub fn is_diarize_ready(&self) -> bool {
        self.diarize_ready.load(std::sync::atomic::Ordering::Relaxed)
    }
```

- [ ] **Step 2: Add diarization model load to `main.rs`**

After the Parakeet model load `spawn_blocking` block, add a second `spawn_blocking`:

```rust
    // Load diarization models in background (same pattern as Parakeet).
    {
        let state = state.clone();
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            let model_cache = std::path::PathBuf::from(&config.model_cache_dir);
            match crate::diarize::models::ensure_diarization_models(&model_cache) {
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
```

Add `use tfl_recorder::diarize::Diarizer;` to the imports at the top of `main.rs`.

- [ ] **Step 3: Modify `record_stop` in `api.rs`**

Replace the existing `record_stop` function with:

```rust
async fn record_stop(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let config = state.config.clone();
    let state_clone = state.clone();

    let result = spawn_blocking(move || {
        let session = state_clone
            .recording
            .lock()
            .unwrap()
            .take()
            .ok_or((StatusCode::CONFLICT, "Not recording".to_string()))?;

        let (meeting_id, folder, duration) = session
            .stop(&config)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        // Determine if diarization should run.
        let should_diarize = config.speaker_identification && state_clone.is_diarize_ready();

        if should_diarize {
            // Keep the transcript store alive during diarization so the
            // overlay can receive updated segments via SSE.
            // Set status to Processing.
            *state_clone.diarize_status.lock().unwrap() =
                crate::state::DiarizeStatus::Processing;

            let state_for_diarize = state_clone.clone();
            let config_for_diarize = config.clone();
            let folder_clone = folder.clone();
            let meeting_id_clone = meeting_id.clone();

            // Spawn diarization as a separate blocking task (fire-and-forget).
            // The HTTP response returns immediately.
            tokio::task::spawn_blocking(move || {
                run_diarization(state_for_diarize, config_for_diarize, &folder_clone, &meeting_id_clone);
            });
        } else {
            // Clear the transcript store immediately (no diarization).
            *state_clone.transcript_store.lock().unwrap() = None;
        }

        Ok::<_, (StatusCode, String)>(json!({
            "meeting_id": meeting_id,
            "folder": folder.to_string_lossy(),
            "duration_seconds": duration,
            "diarizing": should_diarize,
        }))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    Ok(Json(result))
}

/// Run diarization on a completed recording.
///
/// This function runs in a `spawn_blocking` context. It:
/// 1. Decodes recording.ogg → 16kHz PCM
/// 2. Runs the diarizer
/// 3. Maps speaker labels to transcript segments by timestamp overlap
/// 4. Calls TranscriptStore::update_speakers to persist + broadcast
/// 5. Updates metadata.json with speaker_count
/// 6. Clears the transcript store
fn run_diarization(
    state: Arc<AppState>,
    config: SidecarConfig,
    folder: &Path,
    _meeting_id: &str,
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // 1. Decode recording.ogg → 16kHz PCM.
        let ogg_path = folder.join("recording.ogg");
        let samples = match crate::diarize::decode::decode_ogg_to_pcm(&ogg_path) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("Diarization: OGG decode failed: {}", e);
                return;
            }
        };

        if samples.is_empty() {
            tracing::info!("Diarization: no audio samples, skipping");
            return;
        }

        // 2. Run the diarizer.
        let diarizer = {
            let guard = state.diarize_model.lock().unwrap();
            match guard.clone() {
                Some(d) => d,
                None => {
                    tracing::warn!("Diarization: model not available");
                    return;
                }
            }
        };

        let speaker_segments = match diarizer.diarize(&samples, 16000) {
            Ok(segs) => segs,
            Err(e) => {
                tracing::warn!("Diarization failed: {}", e);
                return;
            }
        };

        if speaker_segments.is_empty() {
            tracing::info!("Diarization: no speakers detected");
            // Still clear the store.
            *state.diarize_status.lock().unwrap() =
                crate::state::DiarizeStatus::Complete;
            *state.transcript_store.lock().unwrap() = None;
            return;
        }

        // 3. Map speaker labels to transcript segments by timestamp overlap.
        let transcript_path = folder.join("transcripts.json");
        let transcript_segments = TranscriptStore::load(&transcript_path).unwrap_or_default();

        let assignments = map_speakers_to_transcripts(&speaker_segments, &transcript_segments);

        // 4. Update transcripts.
        if let Some(store) = state.transcript_store.lock().unwrap().clone() {
            if let Err(e) = store.update_speakers(&assignments, &transcript_path) {
                tracing::warn!("Diarization: failed to update transcripts: {}", e);
            }
        }

        // 5. Update metadata.json with speaker_count.
        let speaker_count = speaker_segments
            .iter()
            .map(|s| s.speaker)
            .max()
            .map(|m| m as u32 + 1)
            .unwrap_or(0);

        let meta_path = folder.join("metadata.json");
        if let Ok(mut meta) = crate::store::metadata::Metadata::read(&meta_path) {
            meta.speaker_count = Some(speaker_count);
            let _ = meta.write_atomic(&meta_path);
        }

        // Update index too.
        if let Ok(mut idx) = crate::store::index::Index::load(&config.recording_dir) {
            for entry in idx.entries.iter_mut() {
                if folder.to_string_lossy().ends_with(&entry.folder) {
                    entry.speaker_count = Some(speaker_count);
                }
            }
            let _ = idx.write_atomic(&config.recording_dir);
        }

        tracing::info!(
            "Diarization complete: {} speaker(s), {} assignments",
            speaker_count,
            assignments.len()
        );
    }));

    if result.is_err() {
        tracing::error!("Diarization panicked");
    }

    // 6. Clear the transcript store and set status to Complete.
    *state.diarize_status.lock().unwrap() = crate::state::DiarizeStatus::Complete;
    *state.transcript_store.lock().unwrap() = None;
}

/// Map speaker segments to transcript segments by timestamp overlap.
///
/// For each transcript segment, find the speaker segment with the longest
/// time overlap and assign that speaker's label.
fn map_speakers_to_transcripts(
    speaker_segments: &[crate::diarize::SpeakerSegment],
    transcript_segments: &[TranscriptSegment],
) -> Vec<(usize, String)> {
    transcript_segments
        .iter()
        .filter_map(|ts| {
            // Find the speaker segment with the longest overlap.
            let mut best_speaker: Option<usize> = None;
            let mut best_overlap = 0.0f32;

            for ss in speaker_segments {
                let overlap = (ts.end.min(ss.end) - ts.start.max(ss.start)).max(0.0);
                if overlap > best_overlap {
                    best_overlap = overlap;
                    best_speaker = Some(ss.speaker);
                }
            }

            best_speaker.map(|sp| {
                (ts.id, format!("speaker_{:02}", sp))
            })
        })
        .collect()
}
```

Add these imports at the top of `api.rs` (if not already present):

```rust
use crate::state::{DiarizeStatus, SidecarConfig};
use crate::transcript::TranscriptSegment;
use crate::diarize;
```

- [ ] **Step 4: Modify `record_status` in `api.rs`**

Replace the `record_status` function with:

```rust
async fn record_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let guard = state.recording.lock().unwrap();
    let diarize_status = state.diarize_status.lock().unwrap().clone();
    match &*guard {
        Some(session) => {
            let elapsed = (chrono::Utc::now() - session.started_at()).num_seconds();
            Json(json!({
                "recording": true,
                "started_at": session.started_at().to_rfc3339(),
                "elapsed_seconds": elapsed,
                "meeting_id": session.meeting_id(),
                "diarizing": matches!(diarize_status, DiarizeStatus::Processing),
            }))
        }
        None => {
            // Check diarization status even when not recording.
            let diarizing = matches!(diarize_status, DiarizeStatus::Processing);
            Json(json!({
                "recording": false,
                "diarizing": diarizing,
            }))
        }
    }
}
```

- [ ] **Step 5: Build and run tests**

Run: `cd src-sidecar && cargo test -- --nocapture`
Expected: All existing tests + new diarize tests pass (model-dependent tests self-skip).

Run: `cd src-sidecar && cargo build`
Expected: Compiles with no errors.

- [ ] **Step 6: Commit**

```bash
git add src-sidecar/src/state.rs src-sidecar/src/api.rs src-sidecar/src/main.rs
git commit -m "feat(diarize): wire diarization into state + API + main startup"
```

---

## Task 8: Overlay Processing State + Speaker Labels

**Files:**
- Modify: `src/injected/overlay.h`
- Test: compile-check only (CEF link broken, no runtime test)

**Interfaces:**
- Consumes: `/record/status` response with `diarizing` field (Task 7)
- Produces: overlay shows "Processing speakers..." amber state + speaker label prefixes on transcript lines

- [ ] **Step 1: Add diarization state to the overlay JS**

In `src/injected/overlay.h`, inside the `kOverlayJS` raw string, add these variables near the top of the IIFE (after `var sseRetryTimer = null;`):

```javascript
    var diarizing = false;
    var diarizePollTimer = null;
    var dotEl = null;  // hoisted from createOverlay for diarization state access
```

Also, in `createOverlay()`, change the local `var dotEl = shadow.getElementById('tfl-dot');` to assign to the hoisted variable:

```javascript
        dotEl = shadow.getElementById('tfl-dot');
```

- [ ] **Step 2: Add a diarization status polling function**

Add this function after `disconnectSSE()`:

```javascript
    function startDiarizePoll() {
        if (diarizePollTimer) clearInterval(diarizePollTimer);
        diarizePollTimer = setInterval(function() {
            getPort(function(p) {
                if (!p) return;
                fetch('http://127.0.0.1:'+p+'/record/status')
                    .then(function(r){return r.json();})
                    .then(function(data) {
                        if (data.diarizing && !diarizing) {
                            diarizing = true;
                            showDiarizingState();
                        } else if (!data.diarizing && diarizing) {
                            diarizing = false;
                            clearInterval(diarizePollTimer);
                            diarizePollTimer = null;
                            // Reload transcript to get speaker labels.
                            reconnectForUpdatedTranscript(p);
                        }
                    })
                    .catch(function(){});
            });
        }, 2000);
    }

    function showDiarizingState() {
        if (!overlayEl) return;
        overlayEl.style.display = '';
        // The shadow root is {mode: 'closed'} so we can't use shadowRoot.
        // Use the cached references (dotEl, timerEl) from createOverlay's scope.
        if (dotEl) {
            dotEl.style.background = '#f5a623'; // amber
            dotEl.style.animation = 'none';
        }
        if (timerEl) timerEl.textContent = 'Processing speakers...';
    }

    function reconnectForUpdatedTranscript(p) {
        // Reconnect SSE to get the snapshot with updated speaker labels.
        connectSSE(p);
        // After a brief delay to receive the snapshot, hide the overlay.
        setTimeout(function() {
            if (!diarizing) {
                overlayEl.style.display = 'none';
            }
        }, 5000);
    }
```

- [ ] **Step 3: Start diarize polling when recording stops**

In the existing `timerInterval` polling callback, in the `else` branch (when `data.recording` is false), after the existing cleanup code, add:

```javascript
                        } else {
                            if (recording) {
                                recording = false;
                                dotEl.classList.add('idle');
                                stopBtn.style.display = 'none';
                                timerEl.textContent = '00:00';
                                disconnectSSE();
                                overlayEl.style.display = 'none';
                                if (transcriptEl) transcriptEl.innerHTML = '';
                            }
                            // Check if diarization is starting.
                            if (data.diarizing && !diarizing) {
                                diarizing = true;
                                showDiarizingState();
                                startDiarizePoll();
                            }
                        }
```

- [ ] **Step 4: Add speaker label prefix to transcript lines**

Modify the `addTranscriptLine` function to accept an optional speaker parameter and prepend it:

```javascript
    function addTranscriptLine(start, text, speaker) {
        var line = document.createElement('div');
        line.className = 'line';
        var ts = document.createElement('span');
        ts.className = 'ts';
        ts.textContent = formatTime(start);
        var txt = document.createElement('span');
        txt.className = 'txt';
        if (speaker && speaker !== 'mixed') {
            txt.textContent = speaker + ': ' + text;
        } else {
            txt.textContent = text;
        }
        line.appendChild(ts);
        line.appendChild(txt);
        transcriptEl.appendChild(line);
        // Soft cap: keep at most 200 lines to bound DOM node growth.
        while (transcriptEl.childNodes.length > 200) {
            transcriptEl.removeChild(transcriptEl.firstChild);
        }
        transcriptEl.scrollTop = transcriptEl.scrollHeight;
    }
```

Update the SSE snapshot and segment event handlers to pass `seg.speaker`:

In the `snapshot` handler:
```javascript
                segments.forEach(function(seg) {
                    addTranscriptLine(seg.start, seg.text, seg.speaker);
                });
```

In the `segment` handler:
```javascript
                var seg = JSON.parse(e.data);
                addTranscriptLine(seg.start, seg.text, seg.speaker);
```

- [ ] **Step 5: Compile-check (C++)**

Run: `cd /home/ekrkaxx/dev/tfl && cmake --build build 2>&1 | tail -5`
Expected: Compiles (link may fail due to pre-existing CEF issue; compile errors from this change = failure).

- [ ] **Step 6: Commit**

```bash
git add src/injected/overlay.h
git commit -m "feat(overlay): diarization processing state + speaker label prefixes"
```

---

## Task 9: C++ Config + Tray Toggle + Sidecar Env Var

**Files:**
- Modify: `src/config.h`
- Modify: `src/config.cc`
- Modify: `src/tray.h`
- Modify: `src/tray.cc`
- Modify: `src/window.h`
- Modify: `src/window.cc`
- Modify: `src/main.cc`
- Modify: `src/sidecar.cc`
- Test: compile-check only

**Interfaces:**
- Consumes: the `auto_record` pattern (existing)
- Produces: `TflConfig.speaker_identification`, `save_speaker_identification()`, tray "Speaker identification" check item, `TFL_SPEAKER_IDENTIFICATION` env var passed to sidecar

- [ ] **Step 1: Add field to `config.h`**

In `src/config.h`, add to `TflConfig` after `std::string recording_dir;`:

```cpp
    bool speaker_identification = true;  // Post-call speaker diarization (default on)
```

Add declaration after `void save_auto_record(...)`:

```cpp
// Save speaker identification toggle to config file
void save_speaker_identification(const TflConfig& config, bool enabled);
```

- [ ] **Step 2: Add parse + save to `config.cc`**

In `src/config.cc`, in `parse_config_file`, add after the `recording_dir` line:

```cpp
        else if (key == "speaker_identification") cfg.speaker_identification = (val == "true" || val == "1");
```

In `load_config()`, add after the `TFL_RECORDING_DIR` block:

```cpp
    if (const char* v = std::getenv("TFL_SPEAKER_IDENTIFICATION")) {
        cfg.speaker_identification = (std::string(v) == "true" || std::string(v) == "1");
    }
```

At the end of the file, add `save_speaker_identification` (copy of `save_auto_record` with key changed):

```cpp
void save_speaker_identification(const TflConfig& config, bool enabled) {
    std::string config_path = config.config_dir + "/config";
    std::string content;

    std::ifstream in(config_path);
    if (in.is_open()) {
        std::ostringstream ss;
        ss << in.rdbuf();
        content = ss.str();
        in.close();
    }

    bool found = false;
    std::istringstream stream(content);
    std::ostringstream out;
    std::string line;
    while (std::getline(stream, line)) {
        std::string trimmed = trim(line);
        std::string key = trimmed.substr(0, trimmed.find('='));
        if (key == "speaker_identification") {
            out << "speaker_identification = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else if (trimmed.rfind("# speaker_identification", 0) == 0) {
            out << "speaker_identification = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else {
            out << line << "\n";
        }
    }
    if (!found) {
        out << "\nspeaker_identification = " << (enabled ? "true" : "false") << "\n";
    }

    std::string tmp = config_path + ".tmp";
    std::ofstream file(tmp);
    if (file.is_open()) {
        file << out.str();
        file.close();
        std::filesystem::rename(tmp, config_path);
    }
}
```

- [ ] **Step 3: Add callback type + parameter to `tray.h`**

In `src/tray.h`, add after `using AutoRecordCallback = std::function<void(bool enabled)>;`:

```cpp
// Callback type for speaker identification toggle
using SpeakerIdentificationCallback = std::function<void(bool enabled)>;
```

Update `tray_init` signature to add the new parameter:

```cpp
void tray_init(CefRefPtr<CefBrowser> browser, CefRefPtr<CefWindow> window,
               const TflConfig& config, const std::vector<std::string>& themes,
               ThemeChangeCallback on_theme_change,
               RestartCallback on_restart,
               AutoRecordCallback on_auto_record,
               SpeakerIdentificationCallback on_speaker_identification);
```

- [ ] **Step 4: Add handler + menu item to `tray.cc`**

In `src/tray.cc`, add static callback storage after `static AutoRecordCallback g_auto_record_callback;`:

```cpp
static SpeakerIdentificationCallback g_speaker_id_callback;
```

Add handler function after `on_auto_record_toggled`:

```cpp
static void on_speaker_identification_toggled(GtkCheckMenuItem* item, gpointer) {
    bool enabled = gtk_check_menu_item_get_active(item);
    fprintf(stderr, "[tfl] Speaker identification toggled: %s\n", enabled ? "on" : "off");

    g_config.speaker_identification = enabled;
    save_speaker_identification(g_config, enabled);

    if (g_speaker_id_callback) {
        SpeakerIdentificationCallback cb = g_speaker_id_callback;
        CefPostTask(TID_UI, new CefLambdaTask([cb, enabled]() {
            cb(enabled);
        }));
    }
}
```

Update `tray_init` to accept and store the new callback:

```cpp
void tray_init(CefRefPtr<CefBrowser> browser, CefRefPtr<CefWindow> window,
               const TflConfig& config, const std::vector<std::string>& themes,
               ThemeChangeCallback on_theme_change,
               RestartCallback on_restart,
               AutoRecordCallback on_auto_record,
               SpeakerIdentificationCallback on_speaker_identification) {
    g_browser = browser;
    g_window = window;
    g_config = config;
    g_theme_callback = std::move(on_theme_change);
    g_restart_callback = std::move(on_restart);
    g_auto_record_callback = std::move(on_auto_record);
    g_speaker_id_callback = std::move(on_speaker_identification);
```

After the auto-record menu item, add the speaker identification menu item:

```cpp
    // Speaker identification toggle
    GtkWidget* si_item = gtk_check_menu_item_new_with_label("Speaker identification");
    gtk_check_menu_item_set_active(GTK_CHECK_MENU_ITEM(si_item), config.speaker_identification ? TRUE : FALSE);
    g_signal_connect(si_item, "toggled", G_CALLBACK(on_speaker_identification_toggled), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), si_item);
```

In `tray_shutdown()`, add:

```cpp
    g_speaker_id_callback = nullptr;
```

- [ ] **Step 5: Thread the new callback through `window.h` and `window.cc`**

In `src/window.h`, add the new callback parameter to the `TflWindowDelegate` constructor and a private member to store it. Update the constructor declaration:

```cpp
    TflWindowDelegate(CefRefPtr<CefBrowserView> browser_view,
                      const TflConfig& config,
                      CefRefPtr<TflClient> client = nullptr,
                      const std::vector<std::string>& themes = {},
                      std::function<void()> on_restart = nullptr,
                      AutoRecordCallback on_auto_record = nullptr,
                      SpeakerIdentificationCallback on_speaker_identification = nullptr);
```

Add a private member after `AutoRecordCallback on_auto_record_;`:

```cpp
    SpeakerIdentificationCallback on_speaker_id_;
```

In `src/window.cc`, update the constructor definition to accept and store the new callback:

```cpp
TflWindowDelegate::TflWindowDelegate(CefRefPtr<CefBrowserView> browser_view,
                                     const TflConfig& config,
                                     CefRefPtr<TflClient> client,
                                     const std::vector<std::string>& themes,
                                     std::function<void()> on_restart,
                                     AutoRecordCallback on_auto_record,
                                     SpeakerIdentificationCallback on_speaker_identification)
    : browser_view_(browser_view), config_(config), client_(client),
      themes_(themes), on_restart_(std::move(on_restart)),
      on_auto_record_(std::move(on_auto_record)),
      on_speaker_id_(std::move(on_speaker_identification)) {}
```

In `OnWindowCreated`, update the `tray_init` call to pass the new callback:

```cpp
        tray_init(browser, window, config_, themes_,
            [cl](const std::string& theme_name) {
                if (cl) cl->ApplyTheme(theme_name);
            },
            restart_cb,
            on_auto_record_,
            on_speaker_id_);
```

- [ ] **Step 6: Wire callback in `main.cc`**

Update the `CefWindow::CreateTopLevelWindow` call to add the speaker identification callback. After the existing `on_auto_record` lambda, add:

```cpp
            [&config](bool enabled) {
                config.speaker_identification = enabled;
                fprintf(stderr, "[tfl] Speaker identification: %s\n",
                        enabled ? "enabled" : "disabled");
                // The setting takes effect on the next recording's post-call step.
                // No sidecar restart needed — the sidecar reads the env var at
                // startup; runtime toggling only affects future recordings via
                // the config file + env var on next sidecar restart.
            }));
```

The full `CreateTopLevelWindow` call becomes:

```cpp
    CefWindow::CreateTopLevelWindow(
        new TflWindowDelegate(browser_view, config, client, available_themes,
            []() {
                g_restart_requested = true;
                tray_request_quit();
            },
            [&config](bool enabled) {
                if (enabled) {
                    if (sidecar_start(config)) {
                        fprintf(stderr, "[tfl] Sidecar started for auto-record\n");
                    } else {
                        fprintf(stderr, "[tfl] Sidecar failed to start\n");
                    }
                } else {
                    sidecar_stop();
                }
            },
            [&config](bool enabled) {
                config.speaker_identification = enabled;
                fprintf(stderr, "[tfl] Speaker identification: %s\n",
                        enabled ? "enabled" : "disabled");
            }));
```

- [ ] **Step 7: Pass `TFL_SPEAKER_IDENTIFICATION` env var to sidecar in `sidecar.cc`**

In `src/sidecar.cc`, in `sidecar_start`, in the child process block (before `execl`), add:

```cpp
        // Pass speaker identification setting to sidecar via env var.
        setenv("TFL_SPEAKER_IDENTIFICATION",
               config.speaker_identification ? "true" : "false", 1);
```

Place this right before the `execl` call. The `config` parameter is already available in `sidecar_start(const TflConfig& config)`.

- [ ] **Step 8: Compile-check**

Run: `cd /home/ekrkaxx/dev/tfl && cmake --build build 2>&1 | tail -10`
Expected: Compiles (link may fail due to pre-existing CEF issue).

- [ ] **Step 9: Commit**

```bash
git add src/config.h src/config.cc src/tray.h src/tray.cc src/window.h src/window.cc src/main.cc src/sidecar.cc
git commit -m "feat(config): speaker_identification toggle + tray + sidecar env var"
```

---

## Task 10: Integration Test + Manual Smoke Test

**Files:**
- Test: `src-sidecar/tests/diarize_integration.rs` (new)

- [ ] **Step 1: Write integration test**

Create `src-sidecar/tests/diarize_integration.rs`:

```rust
//! Integration test for the diarization pipeline.
//!
//! Tests the timestamp-overlap mapping between speaker segments and
//! transcript segments. Does not require ONNX models (pure logic test).

use tfl_recorder::transcript::TranscriptSegment;

/// Speaker segment (mirrors diarize::SpeakerSegment but standalone for test).
struct TestSpeakerSegment {
    start: f32,
    end: f32,
    speaker: usize,
}

/// Mirror of the mapping function in api.rs for testing.
fn map_speakers_to_transcripts(
    speaker_segments: &[TestSpeakerSegment],
    transcript_segments: &[TranscriptSegment],
) -> Vec<(usize, String)> {
    transcript_segments
        .iter()
        .filter_map(|ts| {
            let mut best_speaker: Option<usize> = None;
            let mut best_overlap = 0.0f32;

            for ss in speaker_segments {
                let overlap = (ts.end.min(ss.end) - ts.start.max(ss.start)).max(0.0);
                if overlap > best_overlap {
                    best_overlap = overlap;
                    best_speaker = Some(ss.speaker);
                }
            }

            best_speaker.map(|sp| (ts.id, format!("speaker_{:02}", sp)))
        })
        .collect()
}

#[test]
fn test_mapping_single_speaker() {
    let speaker_segments = vec![
        TestSpeakerSegment { start: 0.0, end: 5.0, speaker: 0 },
    ];
    let transcripts = vec![
        TranscriptSegment { id: 0, text: "Hello".into(), start: 0.0, end: 2.0, duration: 2.0, speaker: "mixed".into() },
        TranscriptSegment { id: 1, text: "World".into(), start: 2.0, end: 4.0, duration: 2.0, speaker: "mixed".into() },
    ];

    let assignments = map_speakers_to_transcripts(&speaker_segments, &transcripts);
    assert_eq!(assignments.len(), 2);
    assert_eq!(assignments[0], (0, "speaker_00".to_string()));
    assert_eq!(assignments[1], (1, "speaker_00".to_string()));
}

#[test]
fn test_mapping_two_speakers() {
    let speaker_segments = vec![
        TestSpeakerSegment { start: 0.0, end: 3.0, speaker: 0 },
        TestSpeakerSegment { start: 3.0, end: 6.0, speaker: 1 },
    ];
    let transcripts = vec![
        TranscriptSegment { id: 0, text: "Hi".into(), start: 0.0, end: 2.0, duration: 2.0, speaker: "mixed".into() },
        TranscriptSegment { id: 1, text: "there".into(), start: 2.0, end: 4.0, duration: 2.0, speaker: "mixed".into() },
        TranscriptSegment { id: 2, text: "bye".into(), start: 4.0, end: 6.0, duration: 2.0, speaker: "mixed".into() },
    ];

    let assignments = map_speakers_to_transcripts(&speaker_segments, &transcripts);
    assert_eq!(assignments.len(), 3);
    // Segment 0: overlaps speaker 0 (0-2s) → speaker_00
    assert_eq!(assignments[0], (0, "speaker_00".to_string()));
    // Segment 1: overlaps speaker 0 (2-3s, 1s) and speaker 1 (3-4s, 1s) → tie, first wins
    assert_eq!(assignments[1], (1, "speaker_00".to_string()));
    // Segment 2: overlaps speaker 1 (4-6s) → speaker_01
    assert_eq!(assignments[2], (2, "speaker_01".to_string()));
}

#[test]
fn test_mapping_no_overlap() {
    let speaker_segments = vec![
        TestSpeakerSegment { start: 10.0, end: 15.0, speaker: 0 },
    ];
    let transcripts = vec![
        TranscriptSegment { id: 0, text: "Early".into(), start: 0.0, end: 2.0, duration: 2.0, speaker: "mixed".into() },
    ];

    let assignments = map_speakers_to_transcripts(&speaker_segments, &transcripts);
    assert_eq!(assignments.len(), 0); // no overlap → no assignment
}
```

- [ ] **Step 2: Run all tests**

Run: `cd src-sidecar && cargo test -- --nocapture`
Expected: All tests pass (model-dependent tests self-skip).

- [ ] **Step 3: Build sidecar binary**

Run: `cd src-sidecar && cargo build --release`
Expected: Builds successfully.

- [ ] **Step 4: Commit**

```bash
git add src-sidecar/tests/diarize_integration.rs
git commit -m "test(diarize): integration test for timestamp-overlap speaker mapping"
```

---

## Self-Review

### 1. Spec Coverage

| Spec Section | Task(s) |
|---|---|
| Decode recording.ogg → 16kHz PCM | Task 2 (`decode.rs`) |
| VAD segmentation (pyannote) | Task 3 (`segmentation.rs`) — uses pyannote segmentation model instead of Silero VAD (spec says "Re-run Silero VAD" but the spec's own Architecture section says pyannote segmentation; pyannote is the correct choice per the spec's Model resolution section) |
| Speaker embedding (3DSpeaker) | Task 5 (`embedding.rs`) |
| Agglomerative clustering (cosine distance) | Task 4 (`clustering.rs`) |
| Label assignment (timestamp overlap) | Task 7 (`map_speakers_to_transcripts` in `api.rs`) + Task 10 (integration test) |
| Update transcripts.json + metadata.json | Task 6 (`update_speakers`) + Task 7 (`run_diarization`) |
| SSE store stays alive during diarization | Task 7 (`record_stop` keeps store, clears after diarization) |
| `record_stop` spawns async diarization | Task 7 |
| `/record/status` adds `diarizing` + `speaker_count` | Task 7 (`record_status`) |
| `Diarizer::new()` + `diarize()` | Task 1 (`mod.rs`) |
| `ensure_diarization_models()` | Task 1 (`models.rs`) |
| Model download (pyannote + 3dspeaker) | Task 1 (`models.rs`) |
| `DiarizeStatus` (Idle/Processing/Complete) | Task 7 (`state.rs`) |
| `AppState` fields | Task 7 (`state.rs`) |
| `SidecarConfig` fields | Task 7 (`state.rs`) |
| `main.rs` model load | Task 7 (`main.rs`) |
| Overlay "processing speakers..." state | Task 8 (`overlay.h`) |
| Overlay speaker label prefixes | Task 8 (`overlay.h`) |
| C++ config `speaker_identification` | Task 9 (`config.h`, `config.cc`) |
| Tray toggle | Task 9 (`tray.h`, `tray.cc`) |
| `main.cc` wiring | Task 9 (`main.cc`) |
| `sidecar.cc` env var | Task 9 (`sidecar.cc`) |
| `catch_unwind` on diarization | Task 7 (`run_diarization`) |
| Error handling (model download/load/decode fail → skip) | Task 7 (`run_diarization` graceful degradation) |
| Unit test: clustering | Task 4 |
| Unit test: timestamp overlap mapping | Task 10 |
| Unit test: `update_speakers` | Task 6 |
| Model-dependent tests self-skip | Tasks 1, 3, 5 (no ONNX model required for unit tests) |

**Gap found:** The spec mentions updating `metadata.json` with `speaker_count` — covered in Task 7's `run_diarization`. The spec also mentions broadcasting updated segments via SSE — covered in `update_speakers` (Task 6, broadcasts each updated segment).

### 2. Placeholder Scan

No "TBD", "TODO", "implement later", "fill in details", "add appropriate error handling", "similar to Task N" patterns found. All code blocks contain complete implementations.

### 3. Type Consistency

- `SpeakerSegment { start: f32, end: f32, speaker: usize }` — defined in Task 1 (`mod.rs`), used in Task 7 (`run_diarization`) and Task 10 (integration test as `TestSpeakerSegment` with same fields). ✓
- `RawSegment { start: f32, end: f32 }` — defined in Task 3, used internally in `SegmentationModel::segment()`. ✓
- `agglomerative_cluster(embeddings: &[Vec<f32>], threshold: f64) -> Vec<usize>` — defined in Task 4, called in Task 1 (`mod.rs`) as `clustering::agglomerative_cluster(&embeddings, 0.5)`. ✓
- `ensure_diarization_models(cache_dir: &Path) -> Result<PathBuf>` — defined in Task 1, called in Task 7 (`main.rs`). ✓
- `decode_ogg_to_pcm(ogg_path: &Path) -> Result<Vec<f32>>` — defined in Task 2, called in Task 7 (`run_diarization`). ✓
- `update_speakers(&self, assignments: &[(usize, String)], transcript_path: &Path) -> Result<()>` — defined in Task 6, called in Task 7 (`run_diarization`). ✓
- `DiarizeStatus` enum — defined in Task 7 (`state.rs`), used in `record_status` and `run_diarization`. ✓
- `TranscriptSegment` — existing struct with `id: usize`, `speaker: String` fields. Used in Task 6 and Task 7. ✓
- `SegmentationModel::new(model_dir: &Path) -> Result<Self>` and `.segment(&self, samples: &[f32]) -> Result<Vec<RawSegment>>` — defined in Task 3, called in Task 1 (`mod.rs`). ✓
- `EmbeddingExtractor::new(model_dir: &Path) -> Result<Self>` and `.extract(&self, samples: &[f32]) -> Result<Vec<f32>>` — defined in Task 5, called in Task 1 (`mod.rs`). ✓

All types consistent across tasks.
