//! Diarization model download and cache management.
//!
//! Downloads two ONNX models to `~/.cache/tfl/diarization/`:
//! - `model.onnx` — pyannote segmentation (from a tar.bz2)
//! - `3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx` — speaker embedding
//!
//! NOTE: the task brief specified `flate2` for bzip2 (de)compression, but the
//! `flate2` crate only handles zlib/gzip — it has no `BzDecoder`/`BzEncoder`.
//! The `bzip2` crate provides those types. `flate2` was replaced with `bzip2`
//! in Cargo.toml; `tar` is unchanged (it does not bundle bz2 decompression and
//! just wraps whatever `Read` it is given).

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
    let bz2 = bzip2::read::BzDecoder::new(tar_bytes);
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
            let enc = bzip2::write::BzEncoder::new(
                &mut tar_bytes,
                bzip2::Compression::default(),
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
                    &payload[..],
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