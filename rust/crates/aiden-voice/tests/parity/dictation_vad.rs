//! port-of: renderer/lib/dictation-vad.test.ts

use aiden_voice::vad::{SILENCE_ARM_MS, SILENCE_HANGOVER_MS, SilenceStopDetector, analyser_rms};

/// ts: rms is zero for silence and rises for a peak
#[test]
fn rms_is_zero_for_silence_and_rises_for_peak() {
    assert_eq!(analyser_rms(&[128u8; 16]), 0.0);
    let mut peak = [128u8; 16];
    peak[0] = 255;
    assert!(analyser_rms(&peak) > 0.1);
}

/// ts: silence stop waits for speech, hangover, and the arming window
#[test]
fn silence_stop_waits_for_speech_hangover_and_arming_window() {
    let mut stops = Vec::new();
    let mut now = 1_000u64;
    let mut detector = SilenceStopDetector::default();
    detector.reset(now);
    detector.sample(0.2, now, || stops.push(now));
    assert!(stops.is_empty());
    now += SILENCE_ARM_MS;
    detector.sample(0.2, now, || stops.push(now));
    now += SILENCE_HANGOVER_MS + 10;
    detector.sample(0.0, now, || stops.push(now));
    assert_eq!(stops, vec![now]);
    detector.sample(0.0, now + 1_000, || stops.push(now + 1_000));
    assert_eq!(stops.len(), 1);
}
