//! port-of: renderer/components/aiden-activity-mark.test.tsx

use aiden_ui::activity_mark::{ActivityMark, MarkProps, ShapeKind, css_seconds, delays, level_step, pose, view};

fn shapes(mark: ActivityMark) -> (usize, usize) {
    match mark {
        ActivityMark::TriStep | ActivityMark::Bounce => (3, 0),
        ActivityMark::QuadShuffle => (4, 0),
        ActivityMark::Compose => (0, 3),
        ActivityMark::ScanGrid => (9, 0),
        ActivityMark::Glance => (0, 2),
        _ => (10, 0),
    }
}

/// ts: every activity mark renders as a decorative vector, never a canvas
#[test]
fn every_activity_mark_renders_as_a_decorative_vector_never_a_canvas() {
    for mark in ActivityMark::ALL {
        let p = pose(mark, 0.0, None);
        let circles = p.iter().filter(|s| s.kind == ShapeKind::Circle).count();
        let rects = p.iter().filter(|s| s.kind == ShapeKind::Rect).count();
        assert_eq!((circles, rects), shapes(mark), "{}", mark.as_str());
        assert!(p.len() <= 11);
        // Every shape sits inside the 24-unit view box at rest.
        for s in &p {
            assert!(s.cx >= 0.0 && s.cx <= 24.0 && s.cy >= 0.0 && s.cy <= 24.0, "{}", mark.as_str());
        }
        assert_eq!(ActivityMark::parse(mark.as_str()), Some(mark));
    }
    // Decorative: the Rune view is hidden from assistive technology.
    let mut h = aiden_rune_test::Harness::mount(
        (),
        |_: &(), _| {
            view(MarkProps::new(ActivityMark::TriStep), rune::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, false, 0.0)
        },
        (64.0, 64.0),
        false,
    );
    h.settle();
    assert!(h.tree().as_array().is_some_and(Vec::is_empty), "no accessibility nodes: {}", h.tree());
}

/// ts: marks size to the requested pixels and freeze when inactive
#[test]
fn marks_size_to_the_requested_pixels_and_freeze_when_inactive() {
    let live = MarkProps { size: 64.0, ..MarkProps::new(ActivityMark::TriStep) };
    assert!(!live.paused());
    let mut h = aiden_rune_test::Harness::mount(
        live,
        |s: &MarkProps, _| {
            rune::col().items_start().child(view(*s, rune::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, false, 1.0))
        },
        (100.0, 100.0),
        false,
    );
    h.settle();
    let node = h.by_key("aiden-mark-tri-step").expect("mark");
    assert_eq!(&node.info.rect[2..], &[64.0, 64.0]);

    let frozen = MarkProps { active: false, ..MarkProps::new(ActivityMark::TriStep) };
    assert_eq!(frozen.size, 20.0);
    assert!(frozen.paused());
}

/// ts: only an explicit voice level picks a swell step, clamped to its range
#[test]
fn only_an_explicit_voice_level_picks_a_swell_step_clamped_to_its_range() {
    assert_eq!(level_step(None), None);
    assert_eq!(level_step(Some(0.5)), Some(2));
    assert_eq!(level_step(Some(-2.0)), Some(0));
    assert_eq!(level_step(Some(f64::NAN)), None);
}

/// ts: phase offsets are plain inline delays, so marks mount without custom properties
#[test]
fn phase_offsets_are_plain_inline_delays_so_marks_mount_without_custom_properties() {
    // Strand b draws first (5 circles × 2 tracks), then strand a: column 0 of strand a starts at
    // phase 0; its depth track trails by a quarter of 1.5s, −1.125s.
    let helix = delays(ActivityMark::HelixTwist);
    assert_eq!(helix.len(), 20);
    assert_eq!(css_seconds(helix[10]), "0s");
    assert_eq!(css_seconds(helix[11]), "-1.125s");
    // Swell's second wave sits on a wrapper per circle: one extra delay per circle.
    assert_eq!(delays(ActivityMark::HelixSwell).len(), 30);
}

/// ts: every phase offset starts mid-cycle like the native (t − d) mod D, never as a startup wait
#[test]
fn every_phase_offset_starts_mid_cycle_like_the_native_t_d_mod_d_never_as_a_startup_wait() {
    for mark in ActivityMark::ALL {
        for d in delays(mark) {
            assert!(d <= 0.0, "{} has a positive delay {d}s", mark.as_str());
        }
    }
    // Bounce dot 2 trails dot 1 by 0.13s of a 1.2s cycle: −1.07s, as on iOS and Android.
    assert!(delays(ActivityMark::Bounce).iter().any(|d| css_seconds(*d) == "-1.07s"));
}

/// ts: a mark that freezes mid-cycle rewinds to its t = 0 still pose, and a running one is left alone
#[test]
fn a_mark_that_freezes_mid_cycle_rewinds_to_its_t_0_still_pose_and_a_running_one_is_left_alone() {
    let ink = rune::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    let rects = |props: MarkProps, reduced: bool, t: f64| -> Vec<[f32; 4]> {
        let mut h = aiden_rune_test::Harness::mount(
            (props, reduced, t),
            |s: &(MarkProps, bool, f64), _| view(s.0, rune::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, s.1, s.2),
            (64.0, 64.0),
            false,
        );
        h.settle();
        h.elements().into_iter().filter(|e| e.key.is_none() && e.rect[2] > 0.0).map(|e| e.rect).collect()
    };
    let _ = ink;
    let props = MarkProps::new(ActivityMark::Bounce);
    let still = rects(props, false, 0.0);
    // Running: a mid-cycle time is left alone (dots are lifted).
    assert_ne!(rects(props, false, 0.3), still);
    // Inactive: rewinds to t = 0.
    assert_eq!(rects(MarkProps { active: false, ..props }, false, 0.3), still);
    // Reduce Motion: rewinds to t = 0.
    assert_eq!(rects(props, true, 0.3), still);
}
