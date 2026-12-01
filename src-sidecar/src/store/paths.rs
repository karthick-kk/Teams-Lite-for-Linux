use chrono::{DateTime, Utc};
use std::path::PathBuf;

/// Sanitize a meeting title for use as a filesystem folder name.
/// Replaces anything that isn't alphanumeric, dash, or underscore with underscores.
fn sanitize_title(title: &str) -> String {
    title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

/// Compute the meeting folder path: root/YYYY-MM-DD/{title}_{YYYY-MM-DD_HH-MM}/
pub fn meeting_folder(root: &str, title: &str, started_at: DateTime<Utc>) -> PathBuf {
    let date_str = started_at.format("%Y-%m-%d").to_string();
    let time_str = started_at.format("%Y-%m-%d_%H-%M").to_string();
    let safe_title = sanitize_title(title);
    let folder_name = if safe_title.is_empty() {
        format!("Meeting_{}", time_str)
    } else {
        format!("{}_{}", safe_title, time_str)
    };
    PathBuf::from(root).join(&date_str).join(&folder_name)
}

/// Compute the checkpoints subfolder path inside a meeting folder.
pub fn checkpoints_dir(meeting_folder: &std::path::Path) -> PathBuf {
    meeting_folder.join(".checkpoints")
}