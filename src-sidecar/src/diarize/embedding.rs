//! 3DSpeaker embedding extractor — implemented in Task 5.
//!
//! Temporary shim so the `mod.rs` skeleton compiles. Replaced by the real
//! speaker embedding extraction in Task 5.

use anyhow::Result;
use std::path::Path;

pub struct EmbeddingExtractor;

impl EmbeddingExtractor {
    pub fn new(_model_dir: &Path) -> Result<Self> {
        Ok(Self)
    }

    pub fn extract(&self, _samples: &[f32]) -> Result<Vec<f32>> {
        Ok(Vec::new())
    }
}