//! Pyannote segmentation model — implemented in Task 3.
//!
//! Temporary shim so the `mod.rs` skeleton compiles. Replaced by the real
//! sliding-window segmentation in Task 3.

use anyhow::Result;
use std::path::Path;

use crate::diarize::SpeakerSegment;

pub struct SegmentationModel;

impl SegmentationModel {
    pub fn new(_model_dir: &Path) -> Result<Self> {
        Ok(Self)
    }

    pub fn segment(&self, _samples: &[f32]) -> Result<Vec<SpeakerSegment>> {
        Ok(Vec::new())
    }
}