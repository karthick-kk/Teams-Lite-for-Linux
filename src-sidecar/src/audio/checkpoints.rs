use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};

/// Incrementally saves audio chunks to checkpoint files for crash recovery,
/// then merges them into a final file on finish.
///
/// Pattern from Meetily's `incremental_saver.rs`: every 30 seconds of audio
/// is flushed to `.checkpoints/chunk_NNN.ogg`. On finish (or crash recovery),
/// chunks are concatenated into the final recording file and checkpoints
/// are deleted.
pub struct IncrementalSaver {
    checkpoints_dir: PathBuf,
    final_path: PathBuf,
    chunk_index: u64,
    /// Accumulated bytes that haven't been flushed to a checkpoint yet.
    pending: Vec<u8>,
    /// Bytes per checkpoint (~30s of Opus at 32kbps ≈ 120KB).
    checkpoint_threshold: usize,
}

impl IncrementalSaver {
    pub fn new(checkpoints_dir: &Path, final_path: &Path) -> Self {
        fs::create_dir_all(checkpoints_dir).ok();
        Self {
            checkpoints_dir: checkpoints_dir.to_path_buf(),
            final_path: final_path.to_path_buf(),
            chunk_index: 0,
            pending: Vec::new(),
            checkpoint_threshold: 120_000, // ~30s at 32kbps
        }
    }

    /// Add a chunk of encoded audio data. Flushes to a checkpoint file
    /// when the accumulated data exceeds the threshold.
    pub fn add_chunk(&mut self, data: Vec<u8>) -> Result<()> {
        self.pending.extend(data);
        if self.pending.len() >= self.checkpoint_threshold {
            self.flush_checkpoint()?;
        }
        Ok(())
    }

    fn flush_checkpoint(&mut self) -> Result<()> {
        let path = self
            .checkpoints_dir
            .join(format!("chunk_{:04}.ogg", self.chunk_index));
        fs::write(&path, &self.pending)?;
        self.pending.clear();
        self.chunk_index += 1;
        Ok(())
    }

    /// Merge all checkpoints + pending data into the final file.
    /// Deletes checkpoint files afterward.
    pub fn finish(mut self) -> Result<()> {
        // Flush any remaining pending data
        if !self.pending.is_empty() {
            self.flush_checkpoint()?;
        }

        // Concatenate all checkpoint files
        let mut output = Vec::new();
        for i in 0..self.chunk_index {
            let path = self
                .checkpoints_dir
                .join(format!("chunk_{:04}.ogg", i));
            if path.exists() {
                let data = fs::read(&path)?;
                output.extend(data);
                fs::remove_file(&path)?;
            }
        }

        fs::write(&self.final_path, &output)?;
        Ok(())
    }
}
