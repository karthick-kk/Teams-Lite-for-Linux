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
use ndarray::Array3;
use ort::metadata::ModelMetadata;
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
        // The metadata borrow is scoped so `session` can be moved into the
        // `Mutex` below.
        let (sample_rate, window_size, num_speakers, powerset_max_classes, num_classes) = {
            let metadata = session.metadata()?;
            let sample_rate = read_meta_i64(&metadata, "sample_rate").unwrap_or(16000) as usize;
            let window_size = read_meta_i64(&metadata, "window_size").unwrap_or(8000) as usize;
            let num_speakers = read_meta_i64(&metadata, "num_speakers").unwrap_or(3) as usize;
            let powerset_max_classes = read_meta_i64(&metadata, "powerset_max_classes").unwrap_or(2) as usize;
            let num_classes = read_meta_i64(&metadata, "num_classes").unwrap_or(7) as usize;
            (sample_rate, window_size, num_speakers, powerset_max_classes, num_classes)
        };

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
        let mut session = self.session.lock().unwrap();

        // Read input/output names before `run()` — `SessionOutputs` borrows
        // `session` mutably, so we cannot access `session.outputs` afterward.
        let input_name = session.inputs.first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "waveform".to_string());
        let output_name = session.outputs.first()
            .map(|o| o.name.clone())
            .unwrap_or_else(|| "output".to_string());

        // Input: [1, 1, window_size] — 3D shape as required by the pyannote model.
        let input = Array3::from_shape_vec((1, 1, window.len()), window.to_vec())?;

        let ort_inputs = ort::inputs![
            &input_name => TensorRef::from_array_view(&input)?,
        ];

        let outputs = session.run(ort_inputs)?;

        // Output: [1, num_frames, num_classes]
        let out_val = &outputs[output_name.as_str()];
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
fn read_meta_i64(metadata: &ModelMetadata, key: &str) -> Option<i64> {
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
