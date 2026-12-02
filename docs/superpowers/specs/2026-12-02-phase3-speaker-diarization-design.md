# Phase 3: Post-Call Speaker Diarization

## Overview

After a recording stops, run speaker diarization as a batch post-processing step. The diarizer identifies distinct speakers in the audio and annotates the existing transcript segments with `speaker_00`, `speaker_01`, etc. labels. Live transcription during the call has no speaker labels (`"mixed"`); diarization runs only after the call ends.

The overlay shows a "processing speakers..." state between recording stop and diarization completion. A tray toggle "Speaker identification" (default on) controls whether the post-call step runs.

## Architecture

### Pipeline

```
recording.ogg → decode to 16kHz PCM → VAD segmentation → speaker embedding extraction
    → agglomerative clustering → label assignment → update transcripts.json + metadata.json
```

1. **Decode**: Decode `recording.ogg` (48kHz Opus) to 16kHz mono f32 PCM. The `ogg` + `opus` crates (already dependencies) handle decoding. Resample 48→16kHz using the existing `rubato` FftFixedIn (already a dependency, used by VAD).

2. **VAD segmentation**: Re-run Silero VAD (already loaded, `VadProcessor`) on the 16kHz PCM to get speech segments with timestamps. This is the same VAD used during live transcription, run in batch mode on the full recording.

3. **Speaker embedding**: For each VAD speech segment, extract a fixed-dimensional speaker embedding vector using a 3DSpeaker eres2net model (`3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx`, ~30MB). Run via `ort` (same crate as Parakeet — no new ONNX runtime dependency).

4. **Clustering**: Cluster the embedding vectors using agglomerative hierarchical clustering with cosine distance. The number of speakers is determined automatically (threshold-based stopping rule). Implement in Rust (no external crate needed — the algorithm is ~50 lines).

5. **Label assignment**: Map each VAD segment's cluster label to the corresponding transcript segments by timestamp overlap. A transcript segment overlapping a VAD segment gets that VAD segment's speaker label. For transcript segments spanning multiple VAD segments, assign the speaker with the longest overlap.

6. **Update**: Rewrite `transcripts.json` with updated `speaker` fields. Update `metadata.json` with `speaker_count`. Broadcast updated segments via SSE so a still-connected overlay refreshes.

**SSE lifecycle during diarization**: After `record_stop`, the `transcript_store` is currently cleared to `None`. For diarization, the store must stay alive until diarization completes so the overlay can receive updated segments via SSE. The `record_stop` handler will keep the store alive (not clear it) when diarization is enabled; it clears the store only after diarization completes (or fails). The overlay's status polling detects `diarizing: true` and stays connected to the SSE endpoint.

### Dependency decision: `ort` direct, NOT `sherpa-onnx`

The original brainstorming mentioned sherpa-onnx's `OfflineSpeakerDiarization`. However:
- sherpa-onnx bundles its own ONNX Runtime static library, which conflicts with our existing `ort = "=2.0.0-rc.10"` (different ORT version, potential symbol duplication, doubled binary size ~50MB)
- We already have `ort` working well for Parakeet + Silero VAD
- The 3DSpeaker embedding model is a standard ONNX model — loading it via `ort` is the same pattern as Parakeet
- The pyannote segmentation model is also a standard ONNX model — loadable via `ort`
- Clustering is trivial to implement in Rust

This follows the Phase 2 precedent: the Silero VAD was originally planned via sherpa-onnx but was implemented via `ort` + `silero-rs` directly when the sherpa-onnx URL served an incompatible model version.

### Model resolution

Models resolve to `~/.cache/tfl/diarization/`:
1. Check `~/.cache/tfl/diarization/` for existing models
2. If missing, download from sherpa-onnx GitHub releases on first use:
   - `sherpa-onnx-pyannote-segmentation-3-0` (~75MB) — speech segmentation
   - `3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx` (~30MB) — speaker embedding
3. Download runs in a background thread with `tracing::info!` progress

## Components

### `src-sidecar/src/diarize.rs` (new)

```rust
pub struct Diarizer {
    segmentation_session: Mutex<Session>,  // pyannote
    embedding_session: Mutex<Session>,     // 3dspeaker
}

pub struct SpeakerSegment {
    pub start: f32,
    pub end: f32,
    pub speaker: usize,  // cluster index
}

impl Diarizer {
    pub fn new(model_dir: &Path) -> Result<Self>;
    pub fn diarize(&self, samples: &[f32]) -> Result<Vec<SpeakerSegment>>;  // requires 16kHz
}
```

- `new()`: Load both ONNX sessions from the model directory. Same `ort` Session pattern as `ParakeetModel`.
- `diarize()`: Takes 16kHz mono f32 PCM. Runs pyannote segmentation → for each speech segment, extract embedding → cluster → return speaker-labeled segments with timestamps. Returns `Err` for non-16kHz input (same pattern as `ParakeetModel::transcribe`).

**Risk note**: The pyannote segmentation ONNX model's input/output shapes must be verified at implementation time (it may require state tensors like Silero VAD, or have a different input format than expected). The implementation task must inspect the ONNX graph with `ort::Session::inputs`/`outputs` before writing inference code, same as was done for Parakeet in Phase 2.

### `src-sidecar/src/diarize_models.rs` (new)

```rust
pub fn ensure_diarization_models(cache_dir: &Path) -> Result<PathBuf>;
```

Same pattern as `ensure_vad_model` in `vad.rs` — checks for existing models, downloads if missing.

### `src-sidecar/src/transcript.rs` (modified)

Add method:
```rust
pub fn update_speakers(&self, assignments: &[(usize, String)], transcript_path: &Path) -> Result<()>;
```

Takes a list of `(segment_id, speaker_label)` pairs, updates the in-memory segments, rewrites `transcripts.json` atomically, and broadcasts updated segments via SSE.

### `src-sidecar/src/api.rs` (modified)

**`record_stop`**: After `session.stop()`, if `config.speaker_identification` is enabled and models are available:
1. Spawn a `spawn_blocking` diarization job
2. Decode `recording.ogg` → 16kHz PCM
3. Run `Diarizer::diarize()`
4. Map speaker labels to transcript segments by timestamp overlap
5. Call `TranscriptStore::update_speakers()` to persist + broadcast

The HTTP response returns immediately with the recording metadata; diarization runs asynchronously. The overlay polls `/record/status` to detect completion.

**`/record/status`**: Add a `diarizing` field and `speaker_count` field to the response when diarization is in progress or complete.

### `src-sidecar/src/state.rs` (modified)

Add to `SidecarConfig`:
- `diarization_models_dir: String` (defaults to `~/.cache/tfl/diarization/`)
- `speaker_identification: bool` (defaults to `true`, set from `TFL_SPEAKER_IDENTIFICATION` env var — the C++ host passes this on sidecar startup)

Add to `AppState`:
- `diarize_model: Mutex<Option<Arc<Diarizer>>>` (loaded at startup like Parakeet)
- `diarize_ready: AtomicBool`
- `diarize_status: Mutex<DiarizeStatus>` (Idle, Processing, Complete)

### `src-sidecar/src/main.rs` (modified)

Add background `spawn_blocking` diarization model load at startup (same pattern as Parakeet model load).

### `src/injected/overlay.h` (modified)

Add a "processing" visual state:
- When `/record/status` returns `diarizing: true`, show the pill with a spinner/amber dot and "Processing speakers..." text
- When `diarizing` transitions to false and `speaker_count > 0`, show "N speakers identified" briefly, then hide
- Transcript lines update with speaker labels (prefix each line with `Speaker 0:`, `Speaker 1:`, etc.)

### C++ config + tray (modified)

Follow the exact `auto_record` pattern:
- `config.h`: Add `bool speaker_identification = true;` to `TflConfig`
- `config.cc`: Add `save_speaker_identification()` (copy of `save_auto_record` with key changed), parse `speaker_identification` key
- `tray.h`: Add `using SpeakerIdentificationCallback = std::function<void(bool)>;`, add parameter to `tray_init`
- `tray.cc`: Add `on_speaker_identification_toggled` handler, add check menu item "Speaker identification" (default checked)
- `main.cc`: Wire the callback to update `g_config.speaker_identification` and pass to sidecar startup via env var `TFL_SPEAKER_IDENTIFICATION=true|false` (same pattern as `TFL_AUTO_RECORD` and `TFL_RECORDING_DIR` in `sidecar.cc`'s env-var setup)

## Data Flow

```
Call ends → record_stop → session.stop() → (immediate response to caller)
                                ↓
                    if speaker_identification && diarize_ready:
                                ↓
                    spawn_blocking:
                      1. Decode recording.ogg → 16kHz PCM
                      2. Diarizer::diarize(pcm) → Vec<SpeakerSegment>
                      3. Map to transcript segments by timestamp overlap
                      4. TranscriptStore::update_speakers() → rewrite transcripts.json
                      5. Update metadata.json speaker_count
                      6. Set diarize_status = Complete
                                ↓
                    Overlay polls /record/status → sees diarizing:true → "Processing..."
                    Then sees diarizing:false, speaker_count:N → "N speakers" → hide
```

## Error Handling

- **Model download fails**: Diarization skipped, recording remains with `"mixed"` speaker labels. `tracing::warn!` logs the error. Overlay never shows "processing" state.
- **Model load fails at startup**: `diarize_ready` stays false. Same graceful degradation.
- **Decode fails**: Diarization skipped, warning logged.
- **Diarization panic**: Wrap in `catch_unwind` (same as ASR worker). Log error, skip diarization.
- **No transcript segments**: Skip diarization (nothing to label).

## Testing

- Unit test: clustering algorithm with known embeddings (synthetic data)
- Unit test: timestamp overlap mapping with known segments
- Unit test: `update_speakers` correctly rewrites transcripts.json
- Integration test: full diarization pipeline with a synthetic audio file (sine waves at different frequencies to simulate different speakers)
- Model-dependent tests self-skip if models aren't present (same pattern as ASR tests)

## Scope Boundaries

- **In scope**: Post-call batch diarization, model download, speaker label assignment, overlay "processing" state, tray toggle, config persistence
- **Out of scope**: Real-time speaker identification during the call (deferred), speaker naming (just `speaker_00`, `speaker_01`), speaker voice profile reuse across recordings
- **Deferred to Phase 4**: LLM summarization, history dialog
