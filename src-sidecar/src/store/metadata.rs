use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::fs;
use anyhow::Result;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RecordingStatus {
    Recording,
    Complete,
    Interrupted,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metadata {
    pub meeting_id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub duration_seconds: Option<u64>,
    pub sample_rate: u32,
    pub recording_file: String,
    pub transcript_file: String,
    pub status: RecordingStatus,
    pub speaker_count: Option<u32>,
    pub has_summary: bool,
}

impl Metadata {
    /// Write metadata atomically: write to .tmp file, then rename.
    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(self)?;
        fs::write(&tmp_path, json)?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self> {
        let json = fs::read_to_string(path)?;
        Ok(serde_json::from_str(&json)?)
    }
}