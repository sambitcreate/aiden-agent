//! port-of: renderer/lib/live-time-stretch.test.ts

use aiden_live::live_time_stretch::{LiveTimeStretchOptions, LiveTimeStretcher};

const RATE: usize = 24_000;

fn tone(frequency: f64, seconds: f64, amplitude: f32) -> Vec<f32> {
    let length = (RATE as f64 * seconds).round() as usize;
    (0..length)
        .map(|n| (amplitude as f64 * (std::f64::consts::TAU * frequency * n as f64 / RATE as f64).sin()) as f32)
        .collect()
}

fn stretch(input: &[f32], speed: f64, chunk: usize) -> Vec<f32> {
    let mut stretcher = LiveTimeStretcher::new(LiveTimeStretchOptions::default());
    stretcher.set_speed(speed).unwrap();
    let mut parts = Vec::new();
    for slice in input.chunks(chunk) {
        parts.extend(stretcher.process(slice));
    }
    parts.extend(stretcher.drain());
    parts
}

fn measured_frequency(signal: &[f32]) -> f64 {
    let from = signal.len() as f64 * 0.2;
    let to = signal.len() as f64 * 0.8;
    let mut crossings = Vec::new();
    for n in (from.floor() as usize + 1)..(to.floor() as usize) {
        if signal[n - 1] < 0.0 && signal[n] >= 0.0 {
            crossings.push(n);
        }
    }
    assert!(crossings.len() > 10, "the signal still oscillates");
    ((crossings.len() - 1) as f64 * RATE as f64) / (crossings[crossings.len() - 1] - crossings[0]) as f64
}

/// ts: 1× passes audio through untouched
#[test]
fn one_x_passes_audio_through_untouched() {
    let input = tone(330.0, 0.25, 0.5);
    let output = stretch(&input, 1.0, 1_920);
    assert_eq!(output, input);
}

/// ts: faster and slower speeds change the length by the speed
#[test]
fn faster_and_slower_speeds_change_the_length_by_the_speed() {
    let input = tone(220.0, 2.0, 0.5);
    for speed in [0.75, 1.25, 1.5, 2.0] {
        let output = stretch(&input, speed, 1_920);
        let expected = input.len() as f64 / speed;
        assert!(
            (output.len() as f64 - expected).abs() / expected < 0.03,
            "{speed}x: {} samples, expected about {expected}",
            output.len()
        );
    }
}

/// ts: a pure tone keeps its pitch at every offered speed
#[test]
fn a_pure_tone_keeps_its_pitch_at_every_offered_speed() {
    for frequency in [180.0, 440.0] {
        let input = tone(frequency, 1.5, 0.5);
        for speed in [0.75, 1.25, 1.5, 2.0] {
            let measured = measured_frequency(&stretch(&input, speed, 1_920));
            assert!(
                (measured - frequency).abs() / frequency < 0.03,
                "{frequency} Hz at {speed}x came out at {measured:.1} Hz"
            );
        }
    }
}

/// ts: a stretched tone keeps its level and has no clicks at frame or chunk joins
#[test]
fn a_stretched_tone_keeps_its_level_and_has_no_clicks_at_frame_or_chunk_joins() {
    let output = stretch(&tone(200.0, 1.5, 0.5), 1.5, 1_000);
    let start = (output.len() as f64 * 0.1) as usize;
    let end = (output.len() as f64 * 0.9) as usize;
    let steady = &output[start..end];
    let mut peak = 0f32;
    let mut largest_step = 0f32;
    for n in 1..steady.len() {
        peak = peak.max(steady[n].abs());
        largest_step = largest_step.max((steady[n] - steady[n - 1]).abs());
    }
    assert!(peak > 0.4 && peak < 0.6, "peak {peak}");
    assert!(largest_step < 0.06, "largest step {largest_step}");
}

/// ts: reset drops held-back audio so a barge-in leaves nothing queued
#[test]
fn reset_drops_held_back_audio_so_a_barge_in_leaves_nothing_queued() {
    let mut stretcher = LiveTimeStretcher::new(LiveTimeStretchOptions::default());
    stretcher.set_speed(1.5).unwrap();
    stretcher.process(&tone(220.0, 0.1, 0.5));
    assert!(stretcher.pending());
    stretcher.reset();
    assert!(!stretcher.pending());
    assert!(stretcher.drain().is_empty());
}

/// ts: returning to 1× mid-reply first releases what was held back, then passes through
#[test]
fn returning_to_one_x_mid_reply_first_releases_what_was_held_back_then_passes_through() {
    let mut stretcher = LiveTimeStretcher::new(LiveTimeStretchOptions::default());
    stretcher.set_speed(2.0).unwrap();
    let first = stretcher.process(&tone(220.0, 0.2, 0.5));
    stretcher.set_speed(1.0).unwrap();
    let next = tone(220.0, 0.1, 0.5);
    let released = stretcher.process(&next);
    assert!(released.len() > next.len(), "held audio comes out with the new chunk");
    assert!(!stretcher.pending());
    assert_eq!(stretcher.process(&next), next);
    assert!(!first.is_empty());
}

/// ts: speeds that are not positive numbers are refused
#[test]
fn speeds_that_are_not_positive_numbers_are_refused() {
    let mut stretcher = LiveTimeStretcher::new(LiveTimeStretchOptions::default());
    for speed in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(stretcher.set_speed(speed).is_err());
    }
}
