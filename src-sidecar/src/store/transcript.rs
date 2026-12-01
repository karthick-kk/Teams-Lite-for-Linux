use serde::{Deserialize, Serialize};

/// A single transcript segment. Phase 2 fills in the ASR pipeline;
/// Phase 1 only defines the type so the storage layer is ready.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub id: String,
    pub text: String,
    pub start: f64,      // seconds from recording start
    pub end: f64,
    pub duration: f64,
    pub speaker: String, // "mixed" during live, "speaker_NN" after diarization
}