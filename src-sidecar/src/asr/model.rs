//! Parakeet TDT 0.6B v3 (int8) ASR model — direct ONNX Runtime inference.
//!
//! Ports Meetily's `parakeet_engine/model.rs` TDT greedy decoding. The model
//! directory contains 4 artifacts from the Meetily/HuggingFace export:
//!   encoder-model.int8.onnx   (~652MB) — encoder
//!   decoder_joint-model.int8.onnx (~18MB) — decoder + joint
//!   nemo128.onnx              (~140KB) — feature preprocessor
//!   vocab.txt                 (~94KB)  — token vocabulary
//!
//! ## Model I/O shapes (verified from the ONNX graphs)
//!
//! ```text
//! preprocessor:  waveforms[B, N] → features[B, 128, T], features_lens[B]
//! encoder:       audio_signal[B, 128, T], length[B] → outputs[B, 1024, T'], encoded_lengths[B]
//! decoder_joint: encoder_outputs[B, 1024, T'], targets[B, S], target_length[B],
//!                 input_states_1[2, S, 640], input_states_2[2, S, 640]
//!               → outputs[B, S, 1, 8198], prednet_lengths[B],
//!                 output_states_1[2, S, 640], output_states_2[2, S, 640]
//! ```
//!
//! The decoder output's last dim (8198) = vocab_size (8193) + 5 duration symbols.
//! Token logits: `[0..8193]`, duration logits: `[8193..8198]`.

use anyhow::{anyhow, Context, Result};
use ndarray::{Array1, Array2, ArrayD};
use ort::execution_providers::CPUExecutionProvider;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use std::path::Path;
use std::sync::Mutex;

/// TDT decoding constants (from Meetily, verified against NeMo Parakeet TDT spec).
const SUBSAMPLING_FACTOR: usize = 8;
const WINDOW_SIZE: f32 = 0.01; // 10ms frames
#[allow(dead_code)]
const MAX_TOKENS_PER_STEP: usize = 3;
/// TDT duration symbols: indices [vocab_size .. vocab_size+5] in the decoder output.
/// Each maps to a duration of 0,1,2,3,4 subsampling frames.
const TDT_DURATIONS: [usize; 5] = [0, 1, 2, 3, 4];
/// Hidden dimension of the decoder RNN states.
const STATE_HIDDEN: usize = 640;
/// Number of RNN layers in the decoder states.
const STATE_LAYERS: usize = 2;

/// A transcribed segment with timestamps.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AsrSegment {
    pub text: String,
    pub start: f32, // seconds from start of audio
    pub end: f32,   // seconds from start of audio
}

/// Parakeet TDT model loaded as 3 ONNX sessions.
///
/// Sessions are wrapped in `Mutex` because `ort::Session::run` requires
/// `&mut self`. The model is designed for single-threaded batch decode from
/// the ASR worker (Task 3), so lock contention is not a concern.
pub struct ParakeetModel {
    encoder: Mutex<Session>,
    decoder_joint: Mutex<Session>,
    preprocessor: Mutex<Session>,
    vocab: Vec<String>,
    blank_idx: i32,
    vocab_size: usize,
    /// Number of duration symbols appended after the vocab in the decoder output.
    num_durations: usize,
}

/// Helper: extract an ort tensor output into an owned ndarray.
/// `try_extract_tensor` returns `(&Shape, &[T])`; we rebuild an ndarray from
/// the shape + flat data so we can slice/permute freely.
fn extract_to_array_f32(
    val: &ort::value::Value<ort::value::DynValueTypeMarker>,
) -> Result<ArrayD<f32>> {
    let (shape, data) = val.try_extract_tensor::<f32>()?;
    let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
    let arr = ArrayD::from_shape_vec(ndarray::IxDyn(&dims), data.to_vec())?;
    Ok(arr)
}

fn extract_to_array_i64(
    val: &ort::value::Value<ort::value::DynValueTypeMarker>,
) -> Result<Array1<i64>> {
    let (_shape, data) = val.try_extract_tensor::<i64>()?;
    let arr = Array1::from_vec(data.to_vec());
    Ok(arr)
}

impl ParakeetModel {
    /// Load the model from a directory containing the 4 artifacts.
    /// Returns `Ok(model)` on success, or an error if any file is missing/invalid.
    pub fn load(model_dir: &Path) -> Result<Self> {
        let encoder_path = model_dir.join("encoder-model.int8.onnx");
        let decoder_path = model_dir.join("decoder_joint-model.int8.onnx");
        let preproc_path = model_dir.join("nemo128.onnx");
        let vocab_path = model_dir.join("vocab.txt");

        for p in [&encoder_path, &decoder_path, &preproc_path, &vocab_path] {
            if !p.exists() {
                return Err(anyhow!("Missing model artifact: {}", p.display()));
            }
        }

        let providers = vec![CPUExecutionProvider::default().build()];

        let encoder = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_execution_providers(providers.clone())?
            .with_parallel_execution(true)?
            .with_intra_threads(2)?
            .commit_from_file(&encoder_path)
            .with_context(|| format!("Failed to load encoder: {}", encoder_path.display()))?;

        let decoder_joint = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_execution_providers(providers.clone())?
            .with_parallel_execution(true)?
            .with_intra_threads(2)?
            .commit_from_file(&decoder_path)
            .with_context(|| format!("Failed to load decoder_joint: {}", decoder_path.display()))?;

        let preprocessor = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_execution_providers(providers)?
            .commit_from_file(&preproc_path)
            .with_context(|| format!("Failed to load preprocessor: {}", preproc_path.display()))?;

        let (vocab, blank_idx) = Self::load_vocab(&vocab_path)?;

        let vocab_size = vocab.len();
        // The decoder output last dim is vocab_size + num_durations.
        // For Parakeet TDT, there are 5 duration symbols (0-4 frames).
        let num_durations = TDT_DURATIONS.len();

        Ok(Self {
            encoder: Mutex::new(encoder),
            decoder_joint: Mutex::new(decoder_joint),
            preprocessor: Mutex::new(preprocessor),
            vocab,
            blank_idx,
            vocab_size,
            num_durations,
        })
    }

    /// Load vocabulary from `vocab.txt`. Each line: `token index`.
    /// The `<blk>` token (blank) is located by name.
    fn load_vocab(path: &Path) -> Result<(Vec<String>, i32)> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read vocab: {}", path.display()))?;
        let mut vocab = Vec::new();
        let mut blank_idx: Option<i32> = None;
        for (i, line) in content.lines().enumerate() {
            let token = line.split_whitespace().next().unwrap_or("");
            // Replace the SentencePiece space marker (▁, U+2581) with a regular space.
            let token = token.replace('\u{2581}', " ");
            if token == "<blk>" {
                blank_idx = Some(i as i32);
            }
            vocab.push(token);
        }
        let blank_idx = blank_idx
            .ok_or_else(|| anyhow!("Vocabulary is missing the <blk> (blank) token"))?;
        Ok((vocab, blank_idx))
    }

    /// Transcribe a batch of f32 samples (16kHz mono).
    /// Returns segments with timestamps relative to the start of `samples`.
    ///
    /// The input must be 16kHz mono; the caller (ASR worker) resamples to
    /// 16kHz before invoking this. Non-16kHz input is rejected here rather
    /// than silently resampled, to avoid dropping trailing audio.
    pub fn transcribe(&self, samples: &[f32], sample_rate: u32) -> Result<Vec<AsrSegment>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }

        if sample_rate != 16000 {
            return Err(anyhow!(
                "ParakeetModel::transcribe requires 16kHz input, got {} Hz",
                sample_rate
            ));
        }

        let samples_len = samples.len() as i64;

        // Stage 1: preprocess (nemo128.onnx) — extract mel features.
        // waveforms: [B, N], waveforms_lens: [B]
        let waveforms = Array2::from_shape_vec((1, samples.len()), samples.to_vec())?;
        let waveforms_lens = Array1::from_vec(vec![samples_len]);

        let preproc_inputs = ort::inputs![
            "waveforms" => TensorRef::from_array_view(&waveforms)?,
            "waveforms_lens" => TensorRef::from_array_view(&waveforms_lens)?,
        ];

        // features: [B, 128, T], features_lens: [B]
        let (features, features_lens) = {
            let mut session = self.preprocessor.lock().unwrap();
            let outputs = session.run(preproc_inputs)?;
            let features = extract_to_array_f32(&outputs["features"])?;
            let features_lens = extract_to_array_i64(&outputs["features_lens"])?;
            (features, features_lens)
        };

        // Stage 2: encode (encoder-model.int8.onnx).
        // audio_signal: [B, 128, T] — same layout as preprocessor output, no transpose.
        let enc_inputs = ort::inputs![
            "audio_signal" => TensorRef::from_array_view(&features)?,
            "length" => TensorRef::from_array_view(&features_lens)?,
        ];

        // encoded: [B, 1024, T'], encoded_lens: [B]
        let (encoded, encoded_lens) = {
            let mut session = self.encoder.lock().unwrap();
            let outputs = session.run(enc_inputs)?;
            let encoded = extract_to_array_f32(&outputs["outputs"])?;
            let encoded_lens = extract_to_array_i64(&outputs["encoded_lengths"])?;
            (encoded, encoded_lens)
        };

        // Stage 3: TDT greedy decoding (decoder_joint-model.int8.onnx).
        let segments = self.decode_tdt(&encoded, &encoded_lens)?;

        Ok(segments)
    }

    /// TDT greedy decode loop. Feeds encoder output through decoder+joint
    /// one frame at a time, emitting tokens + durations.
    ///
    /// The decoder expects:
    ///   encoder_outputs: [B, 1024, T']  (one frame at a time: [1, 1024, 1])
    ///   targets: [B, S]                 (prev token: [1, 1])
    ///   target_length: [B]              ([1])
    ///   input_states_1: [2, S, 640]     ([2, 1, 640])
    ///   input_states_2: [2, S, 640]     ([2, 1, 640])
    ///
    /// Output:
    ///   outputs: [B, S, 1, vocab+num_dur]  → token & duration logits
    ///   output_states_1/2: [2, S, 640]     → updated RNN states
    fn decode_tdt(
        &self,
        encoded: &ArrayD<f32>,
        encoded_lens: &Array1<i64>,
    ) -> Result<Vec<AsrSegment>> {
        let actual_len = encoded_lens[0] as usize;

        // Decoder states (RNN) — shape [2, 1, 640], initialized to zeros.
        let mut state1: ArrayD<f32> =
            ArrayD::zeros(ndarray::IxDyn(&[STATE_LAYERS, 1, STATE_HIDDEN]));
        let mut state2: ArrayD<f32> =
            ArrayD::zeros(ndarray::IxDyn(&[STATE_LAYERS, 1, STATE_HIDDEN]));

        // Token sequence.
        let mut tokens: Vec<i32> = Vec::new();
        let mut timestamps: Vec<f32> = Vec::new();

        // Previous token (blank initially).
        let mut prev_token = self.blank_idx;
        let mut current_time = 0.0f32;
        let frame_duration = WINDOW_SIZE * SUBSAMPLING_FACTOR as f32; // 0.08s

        let mut decoder = self.decoder_joint.lock().unwrap();

        for t in 0..actual_len {
            // Slice encoder output for frame t: [1, 1024, 1]
            let frame = encoded.slice(ndarray::s![0..1, .., t..t + 1]);
            let frame = frame.to_owned().into_dyn();

            // Build decoder inputs.
            // Note: decoder expects int32 for targets and target_length.
            let targets = Array2::<i32>::from_shape_vec((1, 1), vec![prev_token as i32])?;
            let target_length = Array1::<i32>::from_vec(vec![1]);

            let dec_inputs = ort::inputs![
                "encoder_outputs" => TensorRef::from_array_view(&frame)?,
                "targets" => TensorRef::from_array_view(&targets)?,
                "target_length" => TensorRef::from_array_view(&target_length)?,
                "input_states_1" => TensorRef::from_array_view(&state1)?,
                "input_states_2" => TensorRef::from_array_view(&state2)?,
            ];

            let dec_outputs = decoder.run(dec_inputs)?;

            // Extract outputs.
            // outputs: [1, 1, 1, vocab+num_dur]
            let outputs = extract_to_array_f32(&dec_outputs["outputs"])?;
            // output_states: [2, 1, 640]
            state1 = extract_to_array_f32(&dec_outputs["output_states_1"])?;
            state2 = extract_to_array_f32(&dec_outputs["output_states_2"])?;

            // Token logits: [0..vocab_size], duration logits: [vocab_size..vocab_size+num_durations]
            let logits = outputs.view();
            let token_logits = logits.slice(ndarray::s![0, 0, 0, 0..self.vocab_size]);
            let duration_logits =
                logits.slice(ndarray::s![0, 0, 0, self.vocab_size..self.vocab_size + self.num_durations]);

            // Greedy: pick best token and best duration.
            let (best_token, _) = token_logits
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap_or((self.blank_idx as usize, &0.0));

            let (best_dur_idx, _) = duration_logits
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap_or((0, &0.0));

            let duration = TDT_DURATIONS.get(best_dur_idx).copied().unwrap_or(0);

            if best_token as i32 != self.blank_idx && best_token as i32 != prev_token {
                tokens.push(best_token as i32);
                timestamps.push(current_time);
            }

            prev_token = best_token as i32;
            current_time += frame_duration * (1.0 + duration as f32);
        }

        // Convert tokens to text. SentencePiece word-boundary markers were
        // already mapped to spaces when loading the vocab, so a leading marker
        // shows up as a leading space — trim it (and any stray whitespace).
        let text: String = tokens
            .iter()
            .map(|&t| self.vocab.get(t as usize).cloned().unwrap_or_default())
            .collect::<String>()
            .trim()
            .to_string();

        if text.trim().is_empty() {
            return Ok(Vec::new());
        }

        // Single segment spanning the whole utterance. VAD already split by
        // speech, so each decode produces one contiguous text block.
        let start = timestamps.first().copied().unwrap_or(0.0);
        let end = current_time;
        Ok(vec![AsrSegment { text, start, end }])
    }
}