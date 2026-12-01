use tfl_recorder::audio::checkpoints::IncrementalSaver;
use tfl_recorder::audio::encoder::OggEncoder;
use tfl_recorder::audio::mixer::AudioMixer;
use std::fs;

#[test]
fn test_mixer_two_equal_length_streams() {
    let mut mixer = AudioMixer::new(48000);
    let mic = vec![0.5_f32; 480];    // 10ms at 48kHz
    let system = vec![0.3_f32; 480];

    let mixed = mixer.mix(&mic, &system);

    assert_eq!(mixed.len(), 480);
    // Fixed blend: system * 1.0 + mic * 0.7 = 0.3 + 0.35 = 0.65
    for s in &mixed {
        assert!((s - 0.65).abs() < 0.001);
    }
}

#[test]
fn test_mixer_handles_different_lengths() {
    let mut mixer = AudioMixer::new(48000);
    let mic = vec![0.5_f32; 480];      // 10ms
    let system = vec![0.3_f32; 960];   // 20ms

    let mixed = mixer.mix(&mic, &system);

    // Output length = max of the two inputs
    assert_eq!(mixed.len(), 960);
    // First 480 samples: both present
    assert!((mixed[0] - 0.65).abs() < 0.001);
    // Last 480 samples: only system
    assert!((mixed[480] - 0.3).abs() < 0.001);
}

#[test]
fn test_mixer_clips_to_range() {
    let mut mixer = AudioMixer::new(48000);
    let mic = vec![1.0_f32; 480];
    let system = vec![1.0_f32; 480];   // 1.0 + 0.7 = 1.7 → clip to 1.0

    let mixed = mixer.mix(&mic, &system);

    for s in &mixed {
        assert!(*s <= 1.0);
    }
}

#[test]
fn test_ogg_encoder_produces_valid_output() {
    let mut encoder = OggEncoder::new(48000, 32000).unwrap();

    // Generate 1 second of 440Hz sine wave at 48kHz
    let samples: Vec<f32> = (0..48000)
        .map(|i| {
            let t = i as f32 / 48000.0;
            (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.3
        })
        .collect();

    // Encode in 20ms frames (960 samples each)
    for chunk in samples.chunks(960) {
        encoder.encode(chunk).unwrap();
    }

    let output = encoder.finish().unwrap();

    // OGG container should be non-empty
    assert!(!output.is_empty());
    // OGG magic bytes: "OggS"
    assert_eq!(&output[0..4], b"OggS");
}

#[test]
fn test_incremental_saver_writes_and_merges() {
    let tmp = tempfile::TempDir::new().unwrap();
    let checkpoints_dir = tmp.path().join(".checkpoints");
    let final_path = tmp.path().join("recording.ogg");

    let mut saver = IncrementalSaver::new(&checkpoints_dir, &final_path);

    // Write 3 chunks of fake OGG data
    saver.add_chunk(b"CHUNK1".to_vec()).unwrap();
    saver.add_chunk(b"CHUNK2".to_vec()).unwrap();
    saver.add_chunk(b"CHUNK3".to_vec()).unwrap();

    // Merge into final file
    saver.finish().unwrap();

    // Final file should contain all chunks concatenated
    let content = fs::read(&final_path).unwrap();
    assert_eq!(content, b"CHUNK1CHUNK2CHUNK3");

    // Checkpoints should be cleaned up
    assert!(checkpoints_dir.exists()); // dir still there
    let remaining: Vec<_> = fs::read_dir(&checkpoints_dir).unwrap().collect();
    assert!(
        remaining.is_empty(),
        "checkpoint files should be removed after merge"
    );
}