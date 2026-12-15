//! port-of: main/services/tts/audio-store.test.ts

use aiden_tts::{StoredTtsAudio, TTS_LIMITS, TtsAudioStore, TtsAudioStoreError, TtsWireAudioMime};
use pretty_assertions::assert_eq;

fn audio(size: usize) -> StoredTtsAudio {
    StoredTtsAudio { bytes: vec![0u8; size], mime_type: TtsWireAudioMime::AudioWav, sample_rate: 24_000, channels: 1 }
}

/// ts: reads never evict a soundbite prefix needed for replay
#[test]
fn reads_never_evict_a_soundbite_prefix_needed_for_replay() {
    let mut store = TtsAudioStore::new();
    for segment in 0..4 {
        store.put("job", segment, audio(TTS_LIMITS.segment_audio_max_bytes), false).unwrap();
    }
    store.read("job", 0, 0, TTS_LIMITS.audio_read_max_bytes);
    store.read("job", 1, TTS_LIMITS.segment_audio_max_bytes - 10, 10);
    assert_eq!(
        store.put("job", 4, audio(TTS_LIMITS.segment_audio_max_bytes), false).unwrap_err(),
        TtsAudioStoreError::AudioBufferLimit
    );
    assert_eq!(store.retained_bytes(), TTS_LIMITS.session_audio_max_bytes);
    for segment in 0..4 {
        assert!(store.has("job", segment));
    }
    let mut offset = 0;
    while offset < TTS_LIMITS.segment_audio_max_bytes {
        offset = store.read("job", 0, offset, TTS_LIMITS.audio_read_max_bytes).unwrap().next_offset;
    }
    assert_eq!(
        store.put("job", 4, audio(TTS_LIMITS.segment_audio_max_bytes), false).unwrap_err(),
        TtsAudioStoreError::AudioBufferLimit
    );
    assert!(store.has("job", 0));
    assert!(store.has("job", 1));
    assert_eq!(store.retained_bytes(), TTS_LIMITS.session_audio_max_bytes);
}

/// ts: failed replacement is atomic and repeated release cannot corrupt accounting
#[test]
fn failed_replacement_is_atomic_and_repeated_release_cannot_corrupt_accounting() {
    let mut store = TtsAudioStore::new();
    store.put("job", 0, audio(1), false).unwrap();
    for segment in 1..5 {
        store.put("job", segment, audio(TTS_LIMITS.segment_audio_max_bytes - 1), false).unwrap();
    }
    let before = store.retained_bytes();
    assert_eq!(
        store.put("job", 0, audio(TTS_LIMITS.segment_audio_max_bytes), false).unwrap_err(),
        TtsAudioStoreError::AudioBufferLimit
    );
    assert_eq!(store.read("job", 0, 0, 100).unwrap().segment_bytes, 1);
    assert_eq!(store.retained_bytes(), before);
    store.release_job("job");
    store.release_job("job");
    assert_eq!(store.retained_bytes(), 0);
}

/// ts: reads reject non-progressing or invalid offsets and return independent bounded bytes
#[test]
fn reads_reject_non_progressing_or_invalid_offsets_and_return_independent_bounded_bytes() {
    let mut store = TtsAudioStore::new();
    store.put("job", 0, audio(100), false).unwrap();
    for offset in [-1.0, f64::NAN, f64::INFINITY, 0.5] {
        assert_eq!(store.read_checked("job", 0, offset, 64.0), None);
    }
    for size in [-1.0, 0.0, f64::NAN, f64::INFINITY, 0.5] {
        assert_eq!(store.read_checked("job", 0, 0.0, size), None);
    }
    let mut read = store.read("job", 0, 0, 1).unwrap();
    read.bytes[0] = 42;
    assert_eq!(store.read("job", 0, 0, 1).unwrap().bytes[0], 0);
}
