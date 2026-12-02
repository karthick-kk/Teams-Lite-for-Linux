## Context

The BlackBox feature ships with Parakeet TDT transcription, but the ~670MB model is never downloaded. The sidecar expects it at `~/.local/share/com.meetily.ai/models/parakeet/parakeet-tdt-0.6b-v3-int8/` — a Meetily app path. If the user hasn't installed Meetily, ASR silently fails: recording works but transcripts are empty, with zero UI feedback. The VAD and diarization models already auto-download; Parakeet is the only one that doesn't. This change adds Parakeet model download to TFL's own cache path, surfaces model status in the pill UI, and provides a download button with progress. Then re-releases as v1.8.0.

## 1. Sidecar: `ensure_parakeet_model()` download function

**File: `src-sidecar/src/asr/model.rs`** (new function, following the `ensure_diarization_models` pattern in `diarize/models.rs`)

Add `pub fn ensure_parakeet_model(model_dir: &Path) -> Result<PathBuf>`:
- **4 files** with exact names matching `ParakeetModel::load` (lines 91-94): `encoder-model.int8.onnx` (622MB), `decoder_joint-model.int8.onnx` (17.4MB), `nemo128.onnx` (136KB), `vocab.txt` (92KB)
- **URLs**: `https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/main/<filename>` for each
- **Idempotent**: `if all 4 exist { return Ok(model_dir) }` — per-file `if !path.exists()` guards so partial downloads resume
- **Atomic writes**: download to `path.with_extension("onnx.tmp")` / `path + ".tmp"`, then `std::fs::rename` — prevents truncated files passing the `exists()` check on next launch (the 652MB encoder makes this important; existing VAD/diarize downloads don't do this but should)
- **reqwest::blocking** inside `spawn_blocking` (same as VAD/diarize)
- **Status check** before `.bytes()` (follow VAD pattern, not the tar.bz2 one that skips it)

## 2. Sidecar: model resolution logic in `main.rs`

**File: `src-sidecar/src/main.rs`** (modify the Parakeet `spawn_blocking` block, lines 22-43)

Change the startup load sequence:
1. Check Meetily path (`config.asr_models_dir`) — if all 4 files exist there, load from it (backward compat for Meetily users)
2. If not, check TFL's own path: `~/.cache/tfl/models/parakeet-tdt-0.6b-v3-int8/` (new `config.parakeet_models_dir` field)
3. If files exist there, load from it
4. If neither path has the model, **do NOT auto-download at startup** — leave `models_ready = false`. The user triggers download via the pill button. This avoids a surprise 670MB download on first launch without consent.

The load logic becomes:
```rust
let model_dir = if parakeet_files_exist(&meetily_path) {
    meetily_path  // use existing Meetily install
} else if parakeet_files_exist(&tfl_path) {
    tfl_path  // use previously downloaded copy
} else {
    // Model not found — ASR disabled until user downloads via UI
    tracing::warn!("Parakeet model not found. Use the pill download button to install.");
    return; // early return from spawn_blocking
};
```

## 3. Sidecar: AppState + API for model status and download

**File: `src-sidecar/src/state.rs`**
- Add `parakeet_models_dir: String` to `SidecarConfig` (default `{HOME}/.cache/tfl/models/parakeet-tdt-0.6b-v3-int8`, env override `TFL_PARAKEET_MODELS_DIR`)
- Add to `AppState`:
  - `pub model_download_status: Mutex<ModelDownloadStatus>` — tracks download state
- New enum:
  ```rust
  #[derive(Debug, Clone, serde::Serialize)]
  #[serde(rename_all = "snake_case")]
  pub enum ModelDownloadStatus {
      NotRequired,     // model found at startup (Meetily or pre-downloaded)
      NotDownloaded,   // model missing, user hasn't clicked download
      Downloading { current_file: String, downloaded_bytes: u64, total_bytes: u64 },
      Completed,
      Failed(String),
  }
  ```

**File: `src-sidecar/src/api.rs`**
- **`GET /health`** (line 98-106): add `model_status` field to the JSON response (serialize `ModelDownloadStatus`)
- **New `POST /models/download`**: triggers `ensure_parakeet_model()` in `spawn_blocking`, updating `model_download_status` as each file downloads. Returns 200 immediately (download runs in background; pill polls `/health` for progress). Returns 409 if already downloading.
- **New `GET /models/status`**: returns detailed `ModelDownloadStatus` JSON (the pill polls this instead of cramming everything into `/health`)

The download handler updates `model_download_status` before/after each file:
```rust
// pseudo-structure
*state.model_download_status.lock().unwrap() = ModelDownloadStatus::Downloading { current_file, ... };
// download file...
// after all 4 files: load model, set models_ready, set status to Completed
```

## 4. Pill UI: model status display + download button

**File: `src/injected/overlay.h`**

Changes to `pollStatus()` (line 281): after the existing `/record/status` call, also poll `/health` (or the new `/models/status`) to get `model_status`. When `models_ready` is false and the model is not yet downloaded:

- **Timer text** shows "Models required" instead of "BlackBox"
- **A download button** (cloud-download SVG icon, same `mkIconBtn` pattern) appears in the pill next to the rec button, styled with an accent color (e.g. `#0078d4` blue)
- Clicking it calls `POST /models/download` via `__tflSidecar`
- While downloading: timer text shows "Downloading... 45%" (computed from `downloaded_bytes / total_bytes`), download button disabled
- On `Completed`: timer text shows "Models ready" for 3s then resets to "BlackBox", download button hidden, rec button enabled
- On `Failed`: timer text shows "Download failed", download button re-enabled for retry

New SVG icon needed: `download` (cloud with downward arrow) — add to `buildIcon()` switch (lines 151-191).

CSS additions (in the shadow DOM stylesheet, lines 73-119):
- `.btn.download { color: #0078d4; }` — blue accent for the download button
- `.btn.download:disabled { opacity: 0.5; cursor: default; }`

The existing `pollStatus` 2s interval already polls — we just add a `/health` or `/models/status` fetch alongside `/record/status` in the same function, and branch on the model status before the recording/diarizing logic.

## 5. Config: C++ sidecar env var

**File: `src/sidecar.cc`** (lines 93-105 where env vars are set)

No change needed — `parakeet_models_dir` defaults to `~/.cache/tfl/models/parakeet-tdt-0.6b-v3-int8/` in the sidecar's own `SidecarConfig::default()`. The C++ host doesn't need to set `TFL_PARAKEET_MODELS_DIR` unless overriding.

## 6. Build, test, re-release

1. `cd src-sidecar && cargo build --release` — expect zero warnings
2. `cd /home/ekrkaxx/dev/tfl && cmake --build build-verify --target tfl` — CEF build
3. Deploy to `out/tfl-phase4/`
4. Test: rename the Meetily model dir, launch TFL, verify pill shows "Models required" + download button, click download, verify progress display, verify transcription works after download completes
5. `git add -A && git commit --amend --no-edit` — amend into the existing d8970ab commit
6. Delete remote tag: `git push origin :refs/tags/v1.8.0`
7. Re-tag: `git tag -f v1.8.0`
8. Force push: `git push --force origin main && git push origin v1.8.0`
9. Delete the existing GitHub release: `gh release delete v1.8.0 --yes --cleanup-tag=false`
10. Wait for CI to create the release automatically

## Verification

- **No model present**: rename `~/.local/share/com.meetily.ai/models/parakeet/` → pill shows "Models required" + blue download button, rec button still visible but ASR won't transcribe until models are downloaded
- **Click download**: progress updates in pill timer text ("Downloading... 23%"), button disabled during download
- **Download completes**: "Models ready" → "BlackBox", transcription works on next recording
- **Meetily already installed**: model loads from Meetily path, no download prompt, status shows "NotRequired"
- **Download failure** (e.g. network cut): "Download failed" + button re-enabled for retry
- **Partial download**: only missing files re-downloaded (idempotent per-file)
- **CI**: fresh run triggered by re-pushed tag creates v1.8.0 release with all 4 artifacts