use tfl_recorder::transcript::TranscriptStore;

#[test]
fn test_add_and_snapshot() {
    let store = TranscriptStore::new(16);
    let tmp = std::env::temp_dir().join("tfl-transcript-test.json");
    let _ = std::fs::remove_file(&tmp);

    store.add("Hello world", 0.0, 1.5, &tmp).unwrap();
    store.add("Second segment", 2.0, 3.5, &tmp).unwrap();

    let snap = store.snapshot();
    assert_eq!(snap.len(), 2);
    assert_eq!(snap[0].text, "Hello world");
    assert_eq!(snap[0].id, 0);
    assert_eq!(snap[0].speaker, "mixed");
    assert_eq!(snap[1].text, "Second segment");
    assert_eq!(snap[1].id, 1);

    std::fs::remove_file(&tmp).ok();
}

#[test]
fn test_persist_and_load() {
    let store = TranscriptStore::new(16);
    let tmp = std::env::temp_dir().join("tfl-transcript-persist-test.json");
    let _ = std::fs::remove_file(&tmp);

    store.add("Persisted text", 5.0, 7.0, &tmp).unwrap();

    let loaded = TranscriptStore::load(&tmp).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].text, "Persisted text");
    assert_eq!(loaded[0].start, 5.0);

    std::fs::remove_file(&tmp).ok();
}

#[test]
fn test_subscribe_receives_segments() {
    let store = TranscriptStore::new(16);
    let tmp = std::env::temp_dir().join("tfl-transcript-sub-test.json");
    let _ = std::fs::remove_file(&tmp);

    let mut rx = store.subscribe();
    store.add("Broadcast test", 0.0, 1.0, &tmp).unwrap();

    // The broadcast should have the segment.
    let received = rx.try_recv();
    assert!(received.is_ok(), "Should receive broadcast segment");

    std::fs::remove_file(&tmp).ok();
}