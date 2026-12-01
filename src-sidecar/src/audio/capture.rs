use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::Stream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use tokio::sync::mpsc;
use tracing::{error, info, warn};

const CAPTURE_SAMPLE_RATE: u32 = 48000;

/// Captures microphone audio via cpal and system audio via PulseAudio loopback.
/// Each source runs on its own thread and sends f32 mono chunks through a channel.
pub struct AudioCapture {
    mic_stream: Option<Stream>,
    system_stop: Arc<AtomicBool>,
    system_thread: Option<thread::JoinHandle<()>>,
}

impl AudioCapture {
    /// Start capturing both mic and system audio.
    /// Returns a receiver that yields (mic_samples, system_samples) pairs.
    /// Either source may fail independently; check the returned warnings.
    pub fn start(
        mic_sender: mpsc::UnboundedSender<Vec<f32>>,
        system_sender: mpsc::UnboundedSender<Vec<f32>>,
    ) -> Result<(Self, Vec<String>)> {
        let mut warnings = Vec::new();

        // --- Microphone via cpal ---
        let mic_stream = match Self::start_mic_capture(mic_sender) {
            Ok(stream) => Some(stream),
            Err(e) => {
                warn!("Mic capture failed: {}", e);
                warnings.push(format!("Microphone unavailable: {}", e));
                None
            }
        };

        // --- System audio via PulseAudio loopback ---
        let system_stop = Arc::new(AtomicBool::new(false));
        let stop_clone = system_stop.clone();
        let sender_clone = system_sender;

        let system_thread = thread::Builder::new()
            .name("pulse-system-capture".to_string())
            .spawn(move || {
                if let Err(e) = Self::run_pulse_capture(stop_clone, sender_clone) {
                    warn!("System audio capture failed: {}", e);
                }
            })
            .ok();

        if system_thread.is_none() {
            warnings.push("System audio capture thread failed to start".to_string());
        }

        Ok((
            Self {
                mic_stream,
                system_stop,
                system_thread,
            },
            warnings,
        ))
    }

    fn start_mic_capture(sender: mpsc::UnboundedSender<Vec<f32>>) -> Result<Stream> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| anyhow!("No default input device available"))?;

        info!("Mic device: {}", device.name().unwrap_or_default());

        let config = cpal::StreamConfig {
            channels: 1,
            sample_rate: cpal::SampleRate(CAPTURE_SAMPLE_RATE),
            buffer_size: cpal::BufferSize::Default,
        };

        let stream = device.build_input_stream(
            &config,
            move |data: &[f32], _: &_| {
                let _ = sender.send(data.to_vec());
            },
            |e| error!("Mic stream error: {}", e),
            None,
        )?;

        stream.play()?;
        Ok(stream)
    }

    /// Capture system audio via PulseAudio's simple recording API on the
    /// default sink's monitor source. This captures whatever is playing
    /// through the speakers (remote participants' voices in a Teams call).
    fn run_pulse_capture(
        stop: Arc<AtomicBool>,
        sender: mpsc::UnboundedSender<Vec<f32>>,
    ) -> Result<()> {
        use libpulse_binding::sample::{Format, Spec};
        use libpulse_binding::stream::Direction;
        use libpulse_simple_binding::Simple;

        let spec = Spec {
            format: Format::F32le,
            channels: 1,
            rate: CAPTURE_SAMPLE_RATE,
        };

        // Record from the default sink's monitor.
        // The source name format is "<sink_name>.monitor".
        // We use the default source name, which PulseAudio resolves.
        // If that fails, we try the hardcoded "alsa_output.monitor".
        let simple = Simple::new(
            None,                    // default server
            "tfl-recorder",          // client name
            Direction::Record,       // we want to record
            None,                    // default device (server picks)
            "System Audio",          // stream description
            &spec,
            None,                    // default channel map
            None,                    // default buffer attributes
        )
        .or_else(|_| {
            // Fallback: try the common default monitor source name
            Simple::new(
                None,
                "tfl-recorder",
                Direction::Record,
                Some("alsa_output.pci-0000_00_1b.0.analog-stereo.monitor"),
                "System Audio",
                &spec,
                None,
                None,
            )
        })
        .map_err(|e| anyhow!("PulseAudio simple record failed: {}", e))?;

        info!("PulseAudio system capture started (48kHz mono F32le)");

        let mut buf = [0u8; 3840 * 4]; // 20ms at 48kHz * 4 bytes per f32
        while !stop.load(Ordering::Relaxed) {
            match simple.read(&mut buf) {
                Ok(_) => {
                    let (chunks, _) = buf.as_chunks::<4>();
                    let samples: Vec<f32> = chunks
                        .iter()
                        .map(|chunk| f32::from_le_bytes(*chunk))
                        .collect();
                    if sender.send(samples).is_err() {
                        break; // receiver dropped
                    }
                }
                Err(e) => {
                    warn!("PulseAudio read error: {}", e);
                    break;
                }
            }
        }

        info!("PulseAudio system capture stopped");
        Ok(())
    }

    pub fn stop(self) {
        // Stop system capture thread
        self.system_stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.system_thread {
            let _ = handle.join();
        }
        // Mic stream drops and stops automatically
        drop(self.mic_stream);
    }
}
