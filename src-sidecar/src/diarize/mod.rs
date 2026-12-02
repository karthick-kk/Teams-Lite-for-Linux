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