use tfl_recorder::store::{paths, metadata, index};
use chrono::Utc;
use std::fs;
use tempfile::TempDir;

#[test]
fn test_meeting_folder_path_structure() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_str().unwrap();
    let started = chrono::DateTime::parse_from_rfc3339("2026-12-01T09:30:00Z").unwrap().with_timezone(&Utc);
    
    let folder = paths::meeting_folder(root, "Standup Meeting", started);
    
    // Expected: root/2026-12-01/Standup_Meeting_2026-12-01_09-30/
    assert!(folder.starts_with(root));
    assert!(folder.to_string_lossy().contains("2026-12-01"));
    assert!(folder.to_string_lossy().contains("Standup_Meeting_2026-12-01_09-30"));
}

#[test]
fn test_meeting_folder_sanitizes_title() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_str().unwrap();
    let started = Utc::now();
    
    let folder = paths::meeting_folder(root, "1:1 with John/O'Reilly?", started);
    let name = folder.file_name().unwrap().to_string_lossy().to_string();
    
    // No filesystem-unsafe characters
    assert!(!name.contains(':'));
    assert!(!name.contains('/'));
    assert!(!name.contains('?'));
}

#[test]
fn test_metadata_atomic_write() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("meeting").join("metadata.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    
    let meta = metadata::Metadata {
        meeting_id: "meeting-test123".to_string(),
        title: "Test Meeting".to_string(),
        created_at: Utc::now(),
        completed_at: None,
        duration_seconds: None,
        sample_rate: 48000,
        recording_file: "recording.ogg".to_string(),
        transcript_file: "transcripts.json".to_string(),
        status: metadata::RecordingStatus::Recording,
        speaker_count: None,
        has_summary: false,
    };
    
    meta.write_atomic(&path).unwrap();
    
    let loaded = metadata::Metadata::read(&path).unwrap();
    assert_eq!(loaded.meeting_id, "meeting-test123");
    assert_eq!(loaded.title, "Test Meeting");
    assert_eq!(loaded.status, metadata::RecordingStatus::Recording);
    
    // Temp file should not linger
    assert!(!tmp.path().join("meeting/.metadata.json.tmp").exists());
}

#[test]
fn test_index_add_and_rebuild() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_str().unwrap();
    
    let mut idx = index::Index::new();
    idx.add_entry(index::IndexEntry {
        meeting_id: "meeting-1".to_string(),
        title: "Standup".to_string(),
        date: "2026-12-01".to_string(),
        folder: "2026-12-01/Standup_2026-12-01_09-30".to_string(),
        duration_seconds: None,
        has_summary: false,
        speaker_count: None,
    });
    idx.write_atomic(root).unwrap();
    
    // Load from disk
    let loaded = index::Index::load(root).unwrap();
    assert_eq!(loaded.entries().len(), 1);
    assert_eq!(loaded.entries()[0].meeting_id, "meeting-1");
    
    // Rebuild from disk scan (simulates corruption recovery)
    // Create a meeting folder with metadata so rebuild finds it
    let meeting_dir = tmp.path().join("2026-12-01/Standup_2026-12-01_09-30");
    fs::create_dir_all(&meeting_dir).unwrap();
    let meta = metadata::Metadata {
        meeting_id: "meeting-rebuilt".to_string(),
        title: "Standup".to_string(),
        created_at: Utc::now(),
        completed_at: None,
        duration_seconds: None,
        sample_rate: 48000,
        recording_file: "recording.ogg".to_string(),
        transcript_file: "transcripts.json".to_string(),
        status: metadata::RecordingStatus::Recording,
        speaker_count: None,
        has_summary: false,
    };
    meta.write_atomic(&meeting_dir.join("metadata.json")).unwrap();
    
    let rebuilt = index::Index::rebuild(root).unwrap();
    assert_eq!(rebuilt.entries().len(), 1);
    assert_eq!(rebuilt.entries()[0].meeting_id, "meeting-rebuilt");
}