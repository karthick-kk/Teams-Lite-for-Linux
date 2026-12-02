//! SSE (Server-Sent Events) handler for live transcript streaming.
//!
//! On connect, sends a `snapshot` event with all existing segments, then
//! streams `segment` events as new transcript segments arrive.

use axum::response::sse::{Event, Sse};
use axum::response::IntoResponse;
use futures_util::stream::{self};
use std::convert::Infallible;
use std::sync::Arc;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

use crate::transcript::{TranscriptEvent, TranscriptStore};

/// SSE handler for `GET /transcript`.
/// Sends snapshot of existing segments, then live updates.
pub async fn transcript_sse(
    store: Arc<TranscriptStore>,
) -> impl IntoResponse {
    // Atomically snapshot + subscribe to avoid losing a segment added
    // between the two operations.
    let (snapshot, rx) = store.snapshot_and_subscribe();
    let snapshot_json = serde_json::to_string(&snapshot).unwrap_or_else(|_| "[]".to_string());

    // Live stream: broadcast receiver.
    let live_stream = BroadcastStream::new(rx).filter_map(|result| {
        match result {
            Ok(TranscriptEvent::Segment(segment)) => {
                let json = serde_json::to_string(&segment).ok()?;
                Some(Ok::<_, Infallible>(
                    Event::default().event("segment").data(json),
                ))
            }
            Ok(TranscriptEvent::Snapshot(segments)) => {
                let json = serde_json::to_string(&segments).ok()?;
                Some(Ok::<_, Infallible>(
                    Event::default().event("snapshot").data(json),
                ))
            }
            Err(_) => None,
        }
    });

    // Prepend the snapshot event.
    let snapshot_event = stream::once(async move {
        Ok::<_, Infallible>(
            Event::default()
                .event("snapshot")
                .data(snapshot_json),
        )
    });

    let combined = snapshot_event.chain(live_stream);

    Sse::new(combined).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(std::time::Duration::from_secs(15))
            .text("keep-alive"),
    )
}