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

/// Events broadcast to SSE clients.
///
/// `Segment` is sent for each new transcript segment (live during recording).
/// `Snapshot` is sent when the full transcript is updated (e.g. after
/// diarization relabels segments) — the overlay clears and re-renders all
/// lines rather than appending duplicates.
#[derive(Debug, Clone)]
pub enum TranscriptEvent {
    Segment(TranscriptSegment),
    Snapshot(Vec<TranscriptSegment>),
}

/// Thread-safe transcript store. Holds segments in memory for SSE snapshots
/// and persists them to `transcripts.json` incrementally.
pub struct TranscriptStore {
    segments: Mutex<Vec<TranscriptSegment>>,
    broadcast_tx: broadcast::Sender<TranscriptEvent>,
}

impl TranscriptStore {
    pub fn new(buffer_size: usize) -> Self {
        let (broadcast_tx, _) = broadcast::channel(buffer_size);
        Self {
            segments: Mutex::new(Vec::new()),
            broadcast_tx,
        }
    }

    /// Add a segment. Assigns an ID, stores in memory, broadcasts to SSE clients,
    /// and appends to the transcript file.
    ///
    /// The single `segments` mutex is held for the entire operation so that ID
    /// assignment, the in-memory push, and the read-modify-write to
    /// `transcripts.json` are serialized across concurrent `add` calls (preventing
    /// a segment from reaching memory+broadcast but never persisting due to a
    /// read-modify-write race).
    pub fn add(&self, text: &str, start: f32, end: f32, transcript_path: &Path) -> Result<()> {
        let mut segments = self.segments.lock().unwrap();

        let id = segments.len();
        let segment = TranscriptSegment {
            id,
            text: text.to_string(),
            start,
            end,
            duration: end - start,
            speaker: "mixed".to_string(),
        };

        // Store in memory.
        segments.push(segment.clone());

        // Broadcast to SSE clients (ignore send error — no clients connected).
        let _ = self.broadcast_tx.send(TranscriptEvent::Segment(segment.clone()));

        // Persist while still holding the lock so file updates stay serialized.
        self.persist_append_locked(&segment, transcript_path)?;

        Ok(())
    }

    /// Get all segments (for SSE snapshot on new client connect).
    pub fn snapshot(&self) -> Vec<TranscriptSegment> {
        self.segments.lock().unwrap().clone()
    }

    /// Atomically snapshot existing segments and subscribe to live updates.
    ///
    /// This closes the race where a segment added between `snapshot()` and
    /// `subscribe()` would be lost to the new SSE client — neither in the
    /// snapshot nor broadcast to the not-yet-created receiver.
    pub fn snapshot_and_subscribe(
        &self,
    ) -> (
        Vec<TranscriptSegment>,
        broadcast::Receiver<TranscriptEvent>,
    ) {
        let segments = self.segments.lock().unwrap();
        let snapshot = segments.clone();
        let rx = self.broadcast_tx.subscribe();
        (snapshot, rx)
    }

    /// Get a clone of the broadcast receiver (for SSE connections).
    pub fn subscribe(&self) -> broadcast::Receiver<TranscriptEvent> {
        self.broadcast_tx.subscribe()
    }

    /// Persist a segment to transcripts.json. Reads existing, appends, writes atomic.
    ///
    /// Caller must hold the `segments` mutex.
    ///
    /// If the file already exists but cannot be parsed, an error is returned
    /// rather than silently replacing its contents — this prevents a corrupt file
    /// from being overwritten with `[]` plus the new segment, which would destroy
    /// all previously persisted segments.
    fn persist_append_locked(&self, segment: &TranscriptSegment, path: &Path) -> Result<()> {
        let mut segments: Vec<TranscriptSegment> = if path.exists() {
            let content = std::fs::read_to_string(path)?;
            serde_json::from_str(&content)?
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

    /// Update speaker labels on existing segments.
    ///
    /// Takes a list of `(segment_id, speaker_label)` pairs. For each pair,
    /// updates the in-memory segment's `speaker` field, then rewrites
    /// `transcripts.json` atomically with all segments. Broadcasts each
    /// updated segment via SSE so connected overlay clients refresh.
    ///
    /// Segments not mentioned in `assignments` keep their existing speaker
    /// label (typically "mixed").
    pub fn update_speakers(
        &self,
        assignments: &[(usize, String)],
        transcript_path: &Path,
    ) -> Result<()> {
        if assignments.is_empty() {
            return Ok(());
        }

        let mut segments = self.segments.lock().unwrap();

        // Update in-memory segments.
        for (id, speaker) in assignments {
            if let Some(seg) = segments.iter_mut().find(|s| s.id == *id) {
                seg.speaker = speaker.clone();
            }
        }

        // Rewrite transcripts.json atomically.
        let json = serde_json::to_string_pretty(&*segments)?;
        let tmp = transcript_path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, transcript_path)?;

        // Broadcast a single snapshot event so connected SSE clients clear
        // their transcript panel and re-render with updated speaker labels.
        // Sending N individual segment events would duplicate lines.
        let _ = self.broadcast_tx.send(TranscriptEvent::Snapshot(segments.clone()));

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_update_speakers_basic() {
        let store = TranscriptStore::new(64);
        let dir = tempdir().unwrap();
        let path = dir.path().join("transcripts.json");

        // Add two segments.
        store.add("Hello world", 0.0, 2.0, &path).unwrap();
        store.add("Goodbye", 2.0, 4.0, &path).unwrap();

        // Update speaker labels: segment 0 → "speaker_00", segment 1 → "speaker_01".
        let assignments = vec![
            (0, "speaker_00".to_string()),
            (1, "speaker_01".to_string()),
        ];
        store.update_speakers(&assignments, &path).unwrap();

        // Verify in-memory segments are updated.
        let snapshot = store.snapshot();
        assert_eq!(snapshot[0].speaker, "speaker_00");
        assert_eq!(snapshot[1].speaker, "speaker_01");

        // Verify on-disk file is updated.
        let loaded = TranscriptStore::load(&path).unwrap();
        assert_eq!(loaded[0].speaker, "speaker_00");
        assert_eq!(loaded[1].speaker, "speaker_01");
    }

    #[test]
    fn test_update_speakers_partial() {
        let store = TranscriptStore::new(64);
        let dir = tempdir().unwrap();
        let path = dir.path().join("transcripts.json");

        store.add("First", 0.0, 1.0, &path).unwrap();
        store.add("Second", 1.0, 2.0, &path).unwrap();
        store.add("Third", 2.0, 3.0, &path).unwrap();

        // Update only segment 1.
        let assignments = vec![(1, "speaker_01".to_string())];
        store.update_speakers(&assignments, &path).unwrap();

        let snapshot = store.snapshot();
        assert_eq!(snapshot[0].speaker, "mixed"); // unchanged
        assert_eq!(snapshot[1].speaker, "speaker_01");
        assert_eq!(snapshot[2].speaker, "mixed"); // unchanged
    }

    #[test]
    fn test_update_speakers_empty_assignments() {
        let store = TranscriptStore::new(64);
        let dir = tempdir().unwrap();
        let path = dir.path().join("transcripts.json");

        store.add("Hello", 0.0, 1.0, &path).unwrap();

        // Empty assignments should be a no-op.
        store.update_speakers(&[], &path).unwrap();

        let snapshot = store.snapshot();
        assert_eq!(snapshot[0].speaker, "mixed");
    }

    #[test]
    fn test_update_speakers_broadcasts_snapshot() {
        let store = TranscriptStore::new(64);
        let dir = tempdir().unwrap();
        let path = dir.path().join("transcripts.json");

        store.add("Hello", 0.0, 2.0, &path).unwrap();
        store.add("World", 2.0, 4.0, &path).unwrap();

        // Subscribe to receive broadcast events.
        let mut rx = store.subscribe();

        // Drain the two Segment events from add().
        let _ = rx.try_recv(); // Segment("Hello")
        let _ = rx.try_recv(); // Segment("World")

        let assignments = vec![
            (0, "speaker_00".to_string()),
            (1, "speaker_01".to_string()),
        ];
        store.update_speakers(&assignments, &path).unwrap();

        // Should receive exactly one Snapshot event (not two Segment events).
        let event = rx.try_recv().expect("expected a broadcast event");
        match event {
            TranscriptEvent::Snapshot(segs) => {
                assert_eq!(segs.len(), 2);
                assert_eq!(segs[0].speaker, "speaker_00");
                assert_eq!(segs[1].speaker, "speaker_01");
            }
            TranscriptEvent::Segment(_) => panic!("expected Snapshot, got Segment"),
        }

        // No more events.
        assert!(rx.try_recv().is_err());
    }
}