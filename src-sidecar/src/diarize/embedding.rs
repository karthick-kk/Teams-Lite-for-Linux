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
//! The input rank is read from the graph at load time and stored on the
//! struct; `extract_inner` builds a 2D or 3D tensor accordingly.

use anyhow::{anyhow, Context, Result};
use ndarray::Array2;
use ndarray::Array3;
use ort::execution_providers::CPUExecutionProvider;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use ort::value::ValueType;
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
    /// Rank of the model's input tensor (2 => `[1, N]`, 3 => `[1, 1, N]`).
    input_rank: usize,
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

        // Read actual input/output names and input shape from the ONNX graph.
        let input = session.inputs.first()
            .ok_or_else(|| anyhow!("Embedding model has no inputs"))?;
        let input_name = input.name.clone();

        let input_rank = match &input.input_type {
            ValueType::Tensor { shape, .. } => shape.len(),
            _ => return Err(anyhow!("Embedding model input is not a tensor")),
        };

        let output_name = session.outputs.first()
            .map(|o| o.name.clone())
            .ok_or_else(|| anyhow!("Embedding model has no outputs"))?;

        tracing::info!(
            "Embedding model loaded: input='{}' (rank {}), output='{}'",
            input_name,
            input_rank,
            output_name
        );

        Ok(Self {
            session: Mutex::new(session),
            input_name,
            output_name,
            input_rank,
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
        let mut session = self.session.lock().unwrap();

        let ort_inputs = match self.input_rank {
            // Input shape: [1, num_samples].
            2 => {
                let input = Array2::from_shape_vec((1, samples.len()), samples.to_vec())?;
                ort::inputs![
                    &self.input_name => Tensor::from_array(input)?,
                ]
            }
            // Input shape: [1, 1, num_samples].
            3 => {
                let input = Array3::from_shape_vec((1, 1, samples.len()), samples.to_vec())?;
                ort::inputs![
                    &self.input_name => Tensor::from_array(input)?,
                ]
            }
            rank => {
                return Err(anyhow!(
                    "Unsupported embedding model input rank {} (expected 2 or 3)",
                    rank
                ));
            }
        };

        let outputs = session.run(ort_inputs)?;

        let out_val = &outputs[self.output_name.as_str()];
        let (_shape, data) = out_val.try_extract_tensor::<f32>()?;

        let embedding: Vec<f32> = data.to_vec();

        Ok(l2_normalize(&embedding))
    }
}

/// L2-normalize a vector. A zero-norm vector is returned unchanged.
fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        v.iter().map(|x| x / norm).collect()
    } else {
        v.to_vec()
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

    #[test]
    fn test_l2_normalize_makes_unit_vector() {
        // (3, 4) has norm 5.
        let v = vec![3.0f32, 4.0];
        let n = l2_normalize(&v);
        assert!((n[0] - 0.6).abs() < 1e-6);
        assert!((n[1] - 0.8).abs() < 1e-6);

        let norm: f32 = n.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_l2_normalize_zero_vector_unchanged() {
        let v = vec![0.0f32, 0.0, 0.0];
        assert_eq!(l2_normalize(&v), v);
    }
}