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
        // Skip the OpusHead and OpusTags header packets — they are not audio
        // and feeding them to the Opus decoder causes "corrupted stream".
        if packet.data.starts_with(b"OpusHead") || packet.data.starts_with(b"OpusTags") {
            continue;
        }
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

    let mut resampler = FftFixedIn::new(IN_RATE, OUT_RATE, CHUNK, 2, 1)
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
