use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::fs;
use anyhow::Result;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexEntry {
    pub meeting_id: String,
    pub title: String,
    pub date: String,        // YYYY-MM-DD
    /// ISO 8601 timestamp of when recording started (from metadata.json).
    /// None for entries created before this field was added.
    #[serde(default)]
    pub created_at: Option<String>,
    pub folder: String,      // relative path from recording root
    pub duration_seconds: Option<u64>,
    pub has_summary: bool,
    pub speaker_count: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Index {
    pub entries: Vec<IndexEntry>,
}

impl Default for Index {
    fn default() -> Self {
        Self::new()
    }
}

impl Index {
    pub fn new() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn entries(&self) -> &[IndexEntry] {
        &self.entries
    }

    pub fn add_entry(&mut self, entry: IndexEntry) {
        // Replace if same meeting_id exists
        if let Some(pos) = self.entries.iter().position(|e| e.meeting_id == entry.meeting_id) {
            self.entries[pos] = entry;
        } else {
            self.entries.push(entry);
        }
    }

    pub fn remove_entry(&mut self, meeting_id: &str) {
        self.entries.retain(|e| e.meeting_id != meeting_id);
    }

    pub fn write_atomic(&self, root: &str) -> Result<()> {
        let path = PathBuf::from(root).join("index.json");
        let tmp = PathBuf::from(root).join(".index.json.tmp");
        let json = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, json)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn load(root: &str) -> Result<Self> {
        let path = PathBuf::from(root).join("index.json");
        if !path.exists() {
            return Ok(Self::new());
        }
        let json = fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&json)?)
    }

    /// Rebuild the index by scanning the recording root for metadata.json files.
    /// Used on startup if index.json is missing or corrupt.
    pub fn rebuild(root: &str) -> Result<Self> {
        let mut entries = Vec::new();
        let root_path = Path::new(root);
        
        if !root_path.exists() {
            return Ok(Self::new());
        }

        // Walk root/YYYY-MM-DD/*/metadata.json
        for date_dir in fs::read_dir(root_path)? {
            let date_dir = date_dir?;
            if !date_dir.file_type()?.is_dir() {
                continue;
            }
            let date_name = date_dir.file_name().to_string_lossy().to_string();
            for meeting_dir in fs::read_dir(date_dir.path())? {
                let meeting_dir = meeting_dir?;
                if !meeting_dir.file_type()?.is_dir() {
                    continue;
                }
                let meta_path = meeting_dir.path().join("metadata.json");
                if !meta_path.exists() {
                    continue;
                }
                if let Ok(meta) = crate::store::metadata::Metadata::read(&meta_path) {
                    let meeting_path = meeting_dir.path();
                    let folder = meeting_path.strip_prefix(root_path)
                        .unwrap_or(meeting_path.as_path())
                        .to_string_lossy()
                        .to_string();
                    entries.push(IndexEntry {
                        meeting_id: meta.meeting_id,
                        title: meta.title,
                        date: date_name.clone(),
                        created_at: Some(meta.created_at.to_rfc3339()),
                        folder,
                        duration_seconds: meta.duration_seconds,
                        has_summary: meta.has_summary,
                        speaker_count: meta.speaker_count,
                    });
                }
            }
        }

        // Sort by date descending (newest first)
        entries.sort_by(|a, b| b.date.cmp(&a.date));
        
        Ok(Self { entries })
    }
}