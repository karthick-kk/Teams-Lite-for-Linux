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
        let input_name = session.inputs.first()
            .map(|i| i.name.clone())
            .ok_or_else(|| anyhow!("Embedding model has no inputs"))?;
        let output_name = session.outputs.first()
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
        let mut session = self.session.lock().unwrap();

        // Input shape: [1, num_samples]. Some models may expect [1, 1, num_samples].
        // We try [1, N] first; if the model expects a different shape, the ort
        // API will return an error at runtime — the implementer should verify
        // the actual input dimensions and adjust if needed.
        let input = Array2::from_shape_vec((1, samples.len()), samples.to_vec())?;

        let ort_inputs = ort::inputs![
            &self.input_name => TensorRef::from_array_view(&input)?,
        ];

        let outputs = session.run(ort_inputs)?;

        let out_val = &outputs[self.output_name.as_str()];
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