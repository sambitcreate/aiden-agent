//! port-of: main/services/local-speech-vad.test.ts

use aiden_voice::local_speech::vad::{SampleRange, VAD_PAD_SAMPLES, fixed_chunks, plan_segments};

const SR: usize = 16_000;

fn s(seconds: f64) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (seconds * (SR as f64)).round() as usize
    }
}

/// ts: no speech plans nothing
#[test]
fn no_speech_plans_nothing() {
    assert_eq!(plan_segments(&[], s(10.0), Some(30.0), SR), vec![]);
    assert_eq!(plan_segments(&[], s(10.0), None, SR), vec![]);
}

/// ts: unwindowed models get one trimmed range with padding
#[test]
fn unwindowed_models_get_one_trimmed_range_with_padding() {
    let plan = plan_segments(
        &[SampleRange { start: s(2.0), end: s(3.0) }, SampleRange { start: s(6.0), end: s(7.0) }],
        s(10.0),
        None,
        SR,
    );
    assert_eq!(plan, vec![SampleRange { start: s(2.0) - VAD_PAD_SAMPLES, end: s(7.0) + VAD_PAD_SAMPLES }]);
}

/// ts: padding clamps to the clip
#[test]
fn padding_clamps_to_the_clip() {
    let plan = plan_segments(&[SampleRange { start: 100, end: s(1.0) }], s(1.2), None, SR);
    assert_eq!(plan, vec![SampleRange { start: 0, end: s(1.2) }]);
}

/// ts: close regions merge; windows never exceed 28 s
#[test]
fn close_regions_merge_windows_never_exceed_28_s() {
    let regions = [
        SampleRange { start: s(1.0), end: s(10.0) },
        SampleRange { start: s(10.2), end: s(20.0) },
        SampleRange { start: s(25.0), end: s(40.0) },
    ];
    let plan = plan_segments(&regions, s(45.0), Some(30.0), SR);
    for range in &plan {
        assert!(range.end - range.start <= s(28.0), "{range:?}");
    }
    assert!(plan.len() >= 2);
}

/// ts: a 10-minute recording is fully covered without overlap
#[test]
fn ten_minute_recording_is_fully_covered_without_overlap() {
    let regions: Vec<_> =
        (0..120).map(|i| SampleRange { start: s((i * 5) as f64), end: s((i * 5 + 4) as f64) }).collect();
    let plan = plan_segments(&regions, s(600.0), Some(30.0), SR);
    assert!(plan.len() >= 21);
    for range in &plan {
        assert!(range.end - range.start <= s(28.0));
    }
    for i in 1..plan.len() {
        assert!(plan[i].start >= plan[i - 1].end);
    }
    for region in &regions {
        let covering = plan.iter().filter(|r| r.start <= region.start && r.end >= region.end).count();
        assert_eq!(covering, 1);
    }
}

/// ts: a single region longer than the window is split at the limit
#[test]
fn single_region_longer_than_window_is_split_at_limit() {
    let plan = plan_segments(&[SampleRange { start: 0, end: s(70.0) }], s(70.0), Some(30.0), SR);
    assert_eq!(plan.len(), 3);
    assert_eq!(plan[0].end - plan[0].start, s(28.0));
    assert_eq!(plan.last().unwrap().end, s(70.0));
}

/// ts: fixedChunks covers the clip in ≤28 s pieces for windowed models
#[test]
fn fixed_chunks_covers_clip_in_28s_pieces_for_windowed_models() {
    let lens: Vec<_> = fixed_chunks(s(60.0), Some(30.0), SR).into_iter().map(|r| r.end - r.start).collect();
    assert_eq!(lens, vec![s(28.0), s(28.0), s(4.0)]);
    assert_eq!(fixed_chunks(s(60.0), None, SR), vec![SampleRange { start: 0, end: s(60.0) }]);
}

/// ts: tiny window limits clamp to at least one second instead of looping forever
#[test]
fn tiny_window_limits_clamp_to_at_least_one_second() {
    for max_win in [2.0, 1.0, 0.0, -5.0] {
        let plan = plan_segments(&[SampleRange { start: 0, end: s(5.0) }], s(5.0), Some(max_win), SR);
        assert!(!plan.is_empty() && plan.len() <= 5);
        for range in &plan {
            assert!(range.end - range.start <= s(1.0));
        }
        assert_eq!(plan.last().unwrap().end, s(5.0));
        let chunks: Vec<_> = fixed_chunks(s(3.0), Some(max_win), SR).into_iter().map(|r| r.end - r.start).collect();
        assert_eq!(chunks, vec![s(1.0), s(1.0), s(1.0)]);
    }
}

/// ts: overlapping and nested regions are merged so no audio is dropped
#[test]
fn overlapping_and_nested_regions_are_merged_so_no_audio_is_dropped() {
    let plan = plan_segments(
        &[SampleRange { start: s(1.0), end: s(9.0) }, SampleRange { start: s(2.0), end: s(3.0) }],
        s(10.0),
        None,
        SR,
    );
    assert_eq!(plan.len(), 1);
    assert!(plan[0].start <= s(1.0) && plan[0].end >= s(9.0));
    let touching = plan_segments(
        &[
            SampleRange { start: s(4.0), end: s(6.0) },
            SampleRange { start: s(1.0), end: s(4.0) },
            SampleRange { start: s(5.0), end: s(5.5) },
        ],
        s(10.0),
        Some(30.0),
        SR,
    );
    assert_eq!(touching.iter().filter(|r| r.start <= s(1.0) && r.end >= s(6.0)).count(), 1);
}

/// ts: non-finite window limits plan like an unwindowed model
#[test]
fn non_finite_window_limits_plan_like_unwindowed_model() {
    let regions = [SampleRange { start: s(1.0), end: s(40.0) }];
    for max_win in [f64::NAN, f64::INFINITY] {
        assert_eq!(plan_segments(&regions, s(45.0), Some(max_win), SR), plan_segments(&regions, s(45.0), None, SR));
        assert_eq!(fixed_chunks(s(45.0), Some(max_win), SR), vec![SampleRange { start: 0, end: s(45.0) }]);
    }
}
