//! Integration test for the diarization pipeline.
//!
//! Tests the timestamp-overlap mapping between speaker segments and
//! transcript segments. Does not require ONNX models (pure logic test).

use tfl_recorder::transcript::TranscriptSegment;

/// Speaker segment (mirrors diarize::SpeakerSegment but standalone for test).
struct TestSpeakerSegment {
    start: f32,
    end: f32,
    speaker: usize,
}

/// Mirror of the mapping function in api.rs for testing.
fn map_speakers_to_transcripts(
    speaker_segments: &[TestSpeakerSegment],
    transcript_segments: &[TranscriptSegment],
) -> Vec<(usize, String)> {
    transcript_segments
        .iter()
        .filter_map(|ts| {
            let mut best_speaker: Option<usize> = None;
            let mut best_overlap = 0.0f32;

            for ss in speaker_segments {
                let overlap = (ts.end.min(ss.end) - ts.start.max(ss.start)).max(0.0);
                if overlap > best_overlap {
                    best_overlap = overlap;
                    best_speaker = Some(ss.speaker);
                }
            }

            best_speaker.map(|sp| (ts.id, format!("speaker_{:02}", sp)))
        })
        .collect()
}

#[test]
fn test_mapping_single_speaker() {
    let speaker_segments = vec![
        TestSpeakerSegment { start: 0.0, end: 5.0, speaker: 0 },
    ];
    let transcripts = vec![
        TranscriptSegment { id: 0, text: "Hello".into(), start: 0.0, end: 2.0, duration: 2.0, speaker: "mixed".into() },
        TranscriptSegment { id: 1, text: "World".into(), start: 2.0, end: 4.0, duration: 2.0, speaker: "mixed".into() },
    ];

    let assignments = map_speakers_to_transcripts(&speaker_segments, &transcripts);
    assert_eq!(assignments.len(), 2);
    assert_eq!(assignments[0], (0, "speaker_00".to_string()));
    assert_eq!(assignments[1], (1, "speaker_00".to_string()));
}

#[test]
fn test_mapping_two_speakers() {
    let speaker_segments = vec![
        TestSpeakerSegment { start: 0.0, end: 3.0, speaker: 0 },
        TestSpeakerSegment { start: 3.0, end: 6.0, speaker: 1 },
    ];
    let transcripts = vec![
        TranscriptSegment { id: 0, text: "Hi".into(), start: 0.0, end: 2.0, duration: 2.0, speaker: "mixed".into() },
        TranscriptSegment { id: 1, text: "there".into(), start: 2.0, end: 4.0, duration: 2.0, speaker: "mixed".into() },
        TranscriptSegment { id: 2, text: "bye".into(), start: 4.0, end: 6.0, duration: 2.0, speaker: "mixed".into() },
    ];

    let assignments = map_speakers_to_transcripts(&speaker_segments, &transcripts);
    assert_eq!(assignments.len(), 3);
    // Segment 0: overlaps speaker 0 (0-2s) → speaker_00
    assert_eq!(assignments[0], (0, "speaker_00".to_string()));
    // Segment 1: overlaps speaker 0 (2-3s, 1s) and speaker 1 (3-4s, 1s) → tie, first wins
    assert_eq!(assignments[1], (1, "speaker_00".to_string()));
    // Segment 2: overlaps speaker 1 (4-6s) → speaker_01
    assert_eq!(assignments[2], (2, "speaker_01".to_string()));
}

#[test]
fn test_mapping_no_overlap() {
    let speaker_segments = vec![
        TestSpeakerSegment { start: 10.0, end: 15.0, speaker: 0 },
    ];
    let transcripts = vec![
        TranscriptSegment { id: 0, text: "Early".into(), start: 0.0, end: 2.0, duration: 2.0, speaker: "mixed".into() },
    ];

    let assignments = map_speakers_to_transcripts(&speaker_segments, &transcripts);
    assert_eq!(assignments.len(), 0); // no overlap → no assignment
}
