//! Recording pipeline orchestration.
//!
//! [`RecordingSession`] owns the live audio capture handles and the
//! processing thread that runs capture → mix → encode → checkpoint → finalize.
//! Starting a session creates the meeting folder and wires up the channels;
//! stopping it drains the pipeline, finalizes the OGG file, and updates
//! metadata + index.
//!
//! `RecordingSession` is `!Send + !Sync` because it holds a `cpal::Stream`
//! (which is `!Send` on all platforms by design) and a `std::thread::JoinHandle`.
//! It is therefore stored behind `std::sync::Mutex<Option<RecordingSession>>`
//! and only ever touched from `spawn_blocking` contexts in the axum handlers.

use anyhow::Result;
use chrono::Utc;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{error, info};

use crate::audio::capture::AudioCapture;
use crate::audio::checkpoints::IncrementalSaver;
use crate::audio::encoder::OggEncoder;
use crate::audio::mixer::AudioMixer;
use crate::state::SidecarConfig;
use crate::store::{index, metadata, paths};

/// Opus frame size: 20 ms at 48 kHz = 960 samples.
const FRAME_SIZE: usize = 960;

/// A live recording session.
///
/// Holds the capture handles and the audio processing pipeline. Dropping a
/// session without calling [`stop`](Self::stop) is equivalent to an
/// interrupted recording: the capture stops and the pipeline thread is
/// signaled to finish, but metadata is not finalized.
pub struct RecordingSession {
    meeting_id: String,
    folder_path: PathBuf,
    started_at: chrono::DateTime<chrono::Utc>,
    capture: AudioCapture,
    /// Handle for the audio processing thread (mix → encode → checkpoint).
    pipeline_handle: Option<std::thread::JoinHandle<Result<()>>>,
    /// Sender used to signal the pipeline thread to drain and finish.
    stop_sender: Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<()>>>>,
    /// Sender for feeding mixed audio to the ASR worker (None if ASR disabled).
    ///
    /// Held by the session so the channel stays open for the recording's
    /// lifetime; dropping the session (on stop) disconnects it and ends the
    /// ASR worker thread. The pipeline thread holds its own clone.
    #[allow(dead_code)]
    asr_sender: Option<mpsc::UnboundedSender<Vec<f32>>>,
}

impl RecordingSession {
    /// Start a new recording session.
    ///
    /// Creates the meeting folder, launches capture (mic + system audio),
    /// and spawns the processing thread. Returns the session plus any capture
    /// warnings (e.g. microphone unavailable).
    ///
    /// `started_at` is passed in by the caller so that the ASR worker's
    /// transcript path (computed before this call) and the session's own
    /// folder use the exact same timestamp — avoiding a minute-boundary race
    /// that would send `transcripts.json` to a ghost folder.
    pub fn start(
        title: &str,
        config: &SidecarConfig,
        started_at: chrono::DateTime<chrono::Utc>,
        asr_sender: Option<mpsc::UnboundedSender<Vec<f32>>>,
    ) -> Result<(Self, Vec<String>)> {
        let meeting_id = format!("meeting-{}", uuid::Uuid::new_v4());
        let folder = paths::meeting_folder(&config.recording_dir, title, started_at);
        std::fs::create_dir_all(&folder)?;
        let checkpoints_dir = paths::checkpoints_dir(&folder);
        let recording_path = folder.join("recording.ogg");

        // Channels: capture → pipeline (mic and system on separate channels).
        let (mic_tx, mic_rx) = mpsc::unbounded_channel::<Vec<f32>>();
        let (sys_tx, sys_rx) = mpsc::unbounded_channel::<Vec<f32>>();
        let (stop_tx, stop_rx) = mpsc::unbounded_channel::<()>();

        // Start capture. Either source may fail independently; warnings are
        // surfaced to the caller rather than failing the whole session.
        let (capture, warnings) = AudioCapture::start(mic_tx, sys_tx)?;

        // Spawn the processing thread: mix → encode → checkpoint.
        let checkpoints_clone = checkpoints_dir.clone();
        let recording_path_clone = recording_path.clone();
        let folder_clone = folder.clone();
        let asr_sender_clone = asr_sender.clone();

        let pipeline_handle = std::thread::Builder::new()
            .name("audio-pipeline".to_string())
            .spawn(move || {
                Self::run_pipeline(
                    mic_rx,
                    sys_rx,
                    stop_rx,
                    checkpoints_clone,
                    recording_path_clone,
                    folder_clone,
                    asr_sender_clone,
                )
            })
            .ok();

        let stop_sender = Arc::new(std::sync::Mutex::new(Some(stop_tx)));

        Ok((
            Self {
                meeting_id,
                folder_path: folder,
                started_at,
                capture,
                pipeline_handle,
                stop_sender,
                asr_sender,
            },
            warnings,
        ))
    }

    /// Pipeline thread body: consume mic/system channels, mix, encode, and
    /// checkpoint. On stop signal, flush remaining data and finalize the OGG.
    fn run_pipeline(
        mut mic_rx: mpsc::UnboundedReceiver<Vec<f32>>,
        mut sys_rx: mpsc::UnboundedReceiver<Vec<f32>>,
        stop_rx: mpsc::UnboundedReceiver<()>,
        checkpoints_dir: PathBuf,
        recording_path: PathBuf,
        folder_clone: PathBuf,
        asr_sender: Option<mpsc::UnboundedSender<Vec<f32>>>,
    ) -> Result<()> {
        let mut mixer = AudioMixer::new(48_000);
        let mut encoder = OggEncoder::new(48_000, 32_000)?;
        let mut saver = IncrementalSaver::new(&checkpoints_dir, &recording_path);
        let mut mic_buf: Vec<f32> = Vec::new();
        let mut sys_buf: Vec<f32> = Vec::new();

        // Channel select loop. We poll both audio channels and the stop signal
        // without blocking forever, sleeping briefly when idle to avoid busy
        // looping when no audio is arriving.
        let mut stopped = false;
        let mut mic_disconnected = false;
        let mut sys_disconnected = false;
        // stop_rx lives in this scope; shadow it so we can move it into try_recv loop.
        let mut stop_rx = stop_rx;
        while !stopped {
            let had_mic = match mic_rx.try_recv() {
                Ok(s) => {
                    mic_buf.extend(s);
                    true
                }
                Err(mpsc::error::TryRecvError::Empty) => false,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    // Producer gone; treat as end of mic stream.
                    mic_disconnected = true;
                    false
                }
            };
            let had_sys = match sys_rx.try_recv() {
                Ok(s) => {
                    sys_buf.extend(s);
                    true
                }
                Err(mpsc::error::TryRecvError::Empty) => false,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    sys_disconnected = true;
                    false
                }
            };

            // Mix and encode full frames. We need enough samples from both
            // sources to produce a properly mixed frame. Using || (either
            // source has enough) would encode a frame every time mic OR sys
            // delivered 960 samples — effectively doubling the output duration
            // since both sources run at ~48kHz independently.
            //
            // If one source has disconnected (e.g. mic unavailable), fall back
            // to encoding from the surviving source alone, otherwise the
            // pipeline would hang waiting for data that never arrives.
            loop {
                let have_mic = mic_buf.len() >= FRAME_SIZE;
                let have_sys = sys_buf.len() >= FRAME_SIZE;
                let both_alive = !mic_disconnected && !sys_disconnected;
                let can_encode = if both_alive { have_mic && have_sys } else { have_mic || have_sys };
                if !can_encode { break; }

                let take = mic_buf.len().max(sys_buf.len()).min(FRAME_SIZE);
                let mic_chunk: Vec<f32> = mic_buf.drain(..take.min(mic_buf.len())).collect();
                let sys_chunk: Vec<f32> = sys_buf.drain(..take.min(sys_buf.len())).collect();
                let mixed = mixer.mix(&mic_chunk, &sys_chunk);

                // Tap mixed audio to the ASR worker.
                if let Some(ref asr_tx) = asr_sender {
                    let _ = asr_tx.send(mixed.clone());
                }

                // Encode each complete 960-sample frame.
                for frame in mixed.chunks(FRAME_SIZE) {
                    if frame.len() == FRAME_SIZE {
                        encoder.encode(frame)?;
                    }
                }
            }

            // Check stop signal.
            match stop_rx.try_recv() {
                Ok(_) => stopped = true,
                Err(mpsc::error::TryRecvError::Empty) => {}
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    // Stop sender dropped (e.g. session dropped without stop).
                    stopped = true;
                }
            }

            if !stopped && !had_mic && !had_sys {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }

        // Flush any remaining buffered samples as a final (possibly short) frame.
        if !mic_buf.is_empty() || !sys_buf.is_empty() {
            let mixed = mixer.mix(&mic_buf, &sys_buf);
            // Pad to a full frame so the encoder gets a complete 960-sample chunk.
            let mut frame: Vec<f32> = mixed;
            frame.resize(FRAME_SIZE, 0.0);
            encoder.encode(&frame)?;
        }

        // Finalize the OGG bitstream, then hand the bytes to the saver which
        // merges checkpoints into the final recording file.
        let ogg_bytes = encoder.finish()?;
        saver.add_chunk(ogg_bytes)?;
        saver.finish()?;
        info!("Recording pipeline finished: {}", folder_clone.display());
        Ok(())
    }

    /// Stop the recording, finalize the OGG file, and update metadata + index.
    ///
    /// Consumes the session. Returns `(meeting_id, folder_path, duration_seconds)`.
    pub fn stop(self, config: &SidecarConfig) -> Result<(String, PathBuf, u64)> {
        // Signal the pipeline thread to drain and finish.
        if let Some(tx) = self.stop_sender.lock().unwrap().take() {
            let _ = tx.send(());
        }

        // Stop capture (joins system thread, drops mic stream).
        self.capture.stop();

        // Wait for the pipeline thread to finish finalizing the OGG.
        if let Some(handle) = self.pipeline_handle {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => error!("Pipeline error: {}", e),
                Err(e) => error!("Pipeline thread panicked: {:?}", e),
            }
        }

        let duration = (Utc::now() - self.started_at).num_seconds().max(0) as u64;

        // Update metadata: mark complete with duration.
        let meta_path = self.folder_path.join("metadata.json");
        let mut meta = metadata::Metadata::read(&meta_path)?;
        meta.completed_at = Some(Utc::now());
        meta.duration_seconds = Some(duration);
        meta.status = metadata::RecordingStatus::Complete;
        meta.write_atomic(&meta_path)?;

        // Update the global index.
        let mut idx = index::Index::load(&config.recording_dir)?;
        let folder_rel = self
            .folder_path
            .strip_prefix(&config.recording_dir)
            .unwrap_or(&self.folder_path)
            .to_string_lossy()
            .to_string();
        idx.add_entry(index::IndexEntry {
            meeting_id: self.meeting_id.clone(),
            title: meta.title.clone(),
            date: self.started_at.format("%Y-%m-%d").to_string(),
            created_at: Some(self.started_at.to_rfc3339()),
            folder: folder_rel,
            duration_seconds: Some(duration),
            has_summary: false,
            speaker_count: None,
        });
        idx.write_atomic(&config.recording_dir)?;

        Ok((self.meeting_id, self.folder_path, duration))
    }

    pub fn meeting_id(&self) -> &str {
        &self.meeting_id
    }

    pub fn folder_path(&self) -> &Path {
        &self.folder_path
    }

    pub fn started_at(&self) -> chrono::DateTime<chrono::Utc> {
        self.started_at
    }
}

// SAFETY: `RecordingSession` owns a `cpal::Stream`, which cpal marks `!Send`
// on all platforms (see `NotSendSyncAcrossAllPlatforms` in cpal's source).
// We make `RecordingSession: Send` so it can live behind a `Mutex` inside the
// `Arc<AppState>` shared with axum's `with_state`.
//
// This is sound because the session is only ever accessed while holding the
// `std::sync::Mutex` guard — `start` and `stop` are both invoked from
// `spawn_blocking`, so there is never concurrent access to the `cpal::Stream`.
// The stream is created on one blocking task and dropped (stopped) on a later
// one, but never from two threads at once. The `JoinHandle` and channel
// senders are already `Send`. This mirrors how other Rust audio apps wrap
// cpal streams for use in async runtimes.
unsafe impl Send for RecordingSession {}

