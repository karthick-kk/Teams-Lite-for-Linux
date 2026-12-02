//! Transcript segment storage — in-memory buffer for SSE + incremental
//! `transcripts.json` persistence.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use tokio::sync::broadcast;

/// A transcript segment stored on disk and streamed to the overlay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub id: usize,
    pub text: String,
    pub start: f32,
    pub end: f32,
    pub duration: f32,
    pub speaker: String,
}

/// Thread-safe transcript store. Holds segments in memory for SSE snapshots
/// and persists them to `transcripts.json` incrementally.
pub struct TranscriptStore {
    segments: Mutex<Vec<TranscriptSegment>>,
    broadcast_tx: broadcast::Sender<TranscriptSegment>,
    next_id: Mutex<usize>,
}

impl TranscriptStore {
    pub fn new(buffer_size: usize) -> Self {
        let (broadcast_tx, _) = broadcast::channel(buffer_size);
        Self {
            segments: Mutex::new(Vec::new()),
            broadcast_tx,
            next_id: Mutex::new(0),
        }
    }

    /// Add a segment. Assigns an ID, stores in memory, broadcasts to SSE clients,
    /// and appends to the transcript file.
    pub fn add(&self, text: &str, start: f32, end: f32, transcript_path: &Path) -> Result<()> {
        let id = {
            let mut next = self.next_id.lock().unwrap();
            let id = *next;
            *next += 1;
            id
        };

        let segment = TranscriptSegment {
            id,
            text: text.to_string(),
            start,
            end,
            duration: end - start,
            speaker: "mixed".to_string(),
        };

        // Store in memory.
        self.segments.lock().unwrap().push(segment.clone());

        // Broadcast to SSE clients (ignore send error — no clients connected).
        let _ = self.broadcast_tx.send(segment.clone());

        // Append to transcripts.json (read-modify-write, atomic).
        self.persist_append(&segment, transcript_path)?;

        Ok(())
    }

    /// Get all segments (for SSE snapshot on new client connect).
    pub fn snapshot(&self) -> Vec<TranscriptSegment> {
        self.segments.lock().unwrap().clone()
    }

    /// Get a clone of the broadcast receiver (for SSE connections).
    pub fn subscribe(&self) -> broadcast::Receiver<TranscriptSegment> {
        self.broadcast_tx.subscribe()
    }

    /// Persist a segment to transcripts.json. Reads existing, appends, writes atomic.
    fn persist_append(&self, segment: &TranscriptSegment, path: &Path) -> Result<()> {
        let mut segments: Vec<TranscriptSegment> = if path.exists() {
            let content = std::fs::read_to_string(path)?;
            serde_json::from_str(&content).unwrap_or_default()
        } else {
            Vec::new()
        };
        segments.push(segment.clone());

        let json = serde_json::to_string_pretty(&segments)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Load transcripts from a file (for replaying a recording's transcript).
    pub fn load(path: &Path) -> Result<Vec<TranscriptSegment>> {
        if !path.exists() {
            return Ok(Vec::new());
        }
        let content = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&content).unwrap_or_default())
    }
}