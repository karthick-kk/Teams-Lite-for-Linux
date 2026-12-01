/// Mixes microphone and system-audio streams into a single mono stream.
///
/// v1 uses a fixed blend: system * 1.0 + mic * 0.7, then clips to [-1.0, 1.0].
/// Meetily's dynamic RMS ducking is a possible v2 refinement.
pub struct AudioMixer {
    sample_rate: u32,
    mic_gain: f32,
    system_gain: f32,
}

impl AudioMixer {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            mic_gain: 0.7,
            system_gain: 1.0,
        }
    }

    /// Mix two f32 sample chunks. Output length = max(len(mic), len(system)).
    /// Missing samples from the shorter stream are treated as silence.
    pub fn mix(&mut self, mic: &[f32], system: &[f32]) -> Vec<f32> {
        let max_len = mic.len().max(system.len());
        let mut out = Vec::with_capacity(max_len);
        for i in 0..max_len {
            let m = if i < mic.len() { mic[i] * self.mic_gain } else { 0.0 };
            let s = if i < system.len() { system[i] * self.system_gain } else { 0.0 };
            let mixed = m + s;
            // Clip to [-1.0, 1.0] — Opus expects this range
            out.push(mixed.clamp(-1.0, 1.0));
        }
        out
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}
