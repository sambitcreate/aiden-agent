//! rust-only: cases that main #1245 added to `main/services/computer-use/state-machine.test.ts`; the
//! TypeScript in this tree does not have them yet.
//!
//! The active window and a repeated key press as explicit states.

use aiden_computer_use::state_machine::{
    Bounds, CaptureInput, CaptureMode, CapturePreferences, ElementRecord, KeyRepeatFailure, KeyRepeatProgress,
    KeyRepeatRun, KeyRepeatStop, ScreenshotFrame, TargetPlatform, TargetSnapshot, WindowRecord, WindowSize,
};

const SAFARI_SIZE: WindowSize = WindowSize { width: 800.0, height: 600.0 };

fn window(pid: u64, window_id: u64, size: WindowSize) -> WindowRecord {
    WindowRecord {
        pid,
        window_id,
        app_name: "Safari".to_owned(),
        title: "Example".to_owned(),
        bounds: Some(Bounds { x: 100.0, y: 50.0, width: size.width, height: size.height }),
        z_index: 9.0,
        is_on_screen: true,
    }
}

fn safari() -> WindowRecord {
    window(42, 7, SAFARI_SIZE)
}

fn notes() -> WindowRecord {
    window(99, 12, WindowSize { width: 640.0, height: 480.0 })
}

/// A macOS read of `window` in `mode`, without an image or a size cap.
fn read(window: WindowRecord, mode: CaptureMode) -> CaptureInput {
    let elements = if mode == CaptureMode::Vision {
        Vec::new()
    } else {
        ["First", "Second"]
            .iter()
            .enumerate()
            .map(|(index, label)| ElementRecord {
                index: index as u64,
                token: Some(format!("s00000001:{index}")),
                role: Some("AXButton".to_owned()),
                label: Some((*label).to_owned()),
                ..ElementRecord::default()
            })
            .collect()
    };
    CaptureInput {
        window,
        effective_mode: mode,
        elements,
        screenshot: None,
        max_image_dimension: None,
        platform: TargetPlatform::Darwin,
    }
}

fn prefs(mode: CaptureMode, dimension: Option<i64>) -> CapturePreferences {
    CapturePreferences { preferred_after_mode: mode, max_image_dimension: dimension }
}

fn frame(width: u32, height: u32) -> Option<ScreenshotFrame> {
    Some(ScreenshotFrame { width, height, window_size: Some(SAFARI_SIZE) })
}

fn element_count(target: &TargetSnapshot) -> Option<usize> {
    target.view.as_ref().map(|view| view.elements.len())
}

/// rust-only: #1245: sameWindowIdentity and sameWindowSize enforce exact identity and 0.5pt tolerance
#[test]
fn same_window_identity_and_same_window_size_enforce_exact_identity_and_half_point_tolerance() {
    assert!(safari().same_identity(&window(42, 7, WindowSize { width: 1.0, height: 1.0 })));
    assert!(!safari().same_identity(&window(42, 8, SAFARI_SIZE)));
    assert!(!safari().same_identity(&window(43, 7, SAFARI_SIZE)));
    for (width, height, same) in
        [(800.0, 600.0, true), (800.49, 599.51, true), (800.5, 600.0, false), (800.0, 600.5, false)]
    {
        assert_eq!(SAFARI_SIZE.same_as(WindowSize { width, height }), same, "{width}x{height}");
    }
    // A window whose size is unknown now or then never keeps its screenshot.
    let sized = TargetSnapshot::captured(
        None,
        CaptureInput { screenshot: Some((1600, 1200)), ..read(safari(), CaptureMode::Som) },
    );
    let unsized_window = WindowRecord { bounds: None, ..safari() };
    let now_unknown = TargetSnapshot::captured(Some(&sized), read(unsized_window.clone(), CaptureMode::Ax));
    assert_eq!(now_unknown.screenshot(), None);
    let then_unknown = TargetSnapshot::captured(
        None,
        CaptureInput { screenshot: Some((1600, 1200)), ..read(unsized_window, CaptureMode::Som) },
    );
    assert_eq!(TargetSnapshot::captured(Some(&then_unknown), read(safari(), CaptureMode::Ax)).screenshot(), None);
}

/// rust-only: #1245: TargetSnapshotState: initial none state, bindWindow, clearTarget, and helpers
#[test]
fn a_bound_window_has_default_preferences_and_nothing_to_act_on() {
    let bound = TargetSnapshot::bound(None, safari());
    assert_eq!(bound, TargetSnapshot { window: safari(), prefs: prefs(CaptureMode::Som, None), view: None });
    assert_eq!((bound.element(0), bound.screenshot()), (None, None));
    let mut invalidated = bound.clone();
    invalidated.invalidate();
    assert_eq!(invalidated, bound);
}

/// rust-only: #1245: TargetSnapshotState: som and vision captures set prefs, elements, and screenshot frame
#[test]
fn som_and_vision_captures_set_prefs_elements_and_screenshot_frame() {
    let som = TargetSnapshot::captured(
        None,
        CaptureInput {
            screenshot: Some((1600, 1200)),
            max_image_dimension: Some(1024),
            ..read(safari(), CaptureMode::Som)
        },
    );
    assert_eq!(som.prefs, prefs(CaptureMode::Som, Some(1024)));
    assert_eq!((element_count(&som), som.screenshot()), (Some(2), frame(1600, 1200)));

    let vision = TargetSnapshot::captured(
        Some(&som),
        CaptureInput {
            screenshot: Some((800, 600)),
            max_image_dimension: Some(512),
            ..read(safari(), CaptureMode::Vision)
        },
    );
    assert_eq!(vision.prefs, prefs(CaptureMode::Vision, Some(512)));
    assert_eq!((element_count(&vision), vision.screenshot()), (Some(0), frame(800, 600)));

    let reset = TargetSnapshot::captured(
        Some(&vision),
        CaptureInput { screenshot: Some((1600, 1200)), ..read(safari(), CaptureMode::Som) },
    );
    assert_eq!(reset.prefs, prefs(CaptureMode::Som, None), "a capture without a size cap drops the earlier one");
}

/// rust-only: #1245: TargetSnapshotState: ax on darwin preserves screenshot only for same window and same size (<0.5pt)
#[test]
fn ax_on_darwin_preserves_the_screenshot_only_for_the_same_window_and_size() {
    let vision = TargetSnapshot::captured(
        None,
        CaptureInput {
            screenshot: Some((1600, 1200)),
            max_image_dimension: Some(1024),
            ..read(safari(), CaptureMode::Vision)
        },
    );
    let ax =
        |previous: &TargetSnapshot, window| TargetSnapshot::captured(Some(previous), read(window, CaptureMode::Ax));
    let sized = |width, height| window(42, 7, WindowSize { width, height });

    let same = ax(&vision, sized(800.4, 599.7));
    assert_eq!((same.prefs, element_count(&same)), (vision.prefs, Some(2)));
    assert_eq!(same.screenshot(), vision.screenshot());
    // The tolerance is measured from the size the screenshot was taken at, not from read to read.
    assert_eq!(ax(&same, sized(800.8, 599.4)).screenshot(), None);

    let resized = ax(&vision, sized(800.5, 600.0));
    assert_eq!((resized.prefs, resized.screenshot()), (vision.prefs, None));

    let other = ax(&vision, notes());
    assert_eq!((other.prefs, other.screenshot()), (CapturePreferences::default(), None));

    let mut invalidated = vision.clone();
    invalidated.invalidate();
    assert_eq!((invalidated.prefs, invalidated.view.as_ref()), (vision.prefs, None));
    let after = ax(&invalidated, safari());
    assert_eq!((after.prefs, after.screenshot()), (vision.prefs, None), "an action's screenshot never comes back");
}

/// rust-only: #1245: TargetSnapshotState: ax on linux always retires screenshot frame while preserving prefs
#[test]
fn ax_on_linux_always_retires_the_screenshot_while_preserving_prefs() {
    let linux = |input| CaptureInput { platform: TargetPlatform::Linux, ..input };
    let som = TargetSnapshot::captured(
        None,
        linux(CaptureInput {
            screenshot: Some((1600, 1200)),
            max_image_dimension: Some(768),
            ..read(safari(), CaptureMode::Som)
        }),
    );
    assert!(som.screenshot().is_some());
    let ax = TargetSnapshot::captured(Some(&som), linux(read(safari(), CaptureMode::Ax)));
    assert_eq!((ax.prefs, ax.screenshot()), (prefs(CaptureMode::Som, Some(768)), None));
}

/// rust-only: #1245: TargetSnapshotState: applyChangesOnly and bindWindow preserve prefs on same window and drop tokens/screenshot
#[test]
fn binding_again_preserves_prefs_on_the_same_window_and_drops_tokens_and_screenshot() {
    let som = TargetSnapshot::captured(
        None,
        CaptureInput {
            screenshot: Some((1600, 1200)),
            max_image_dimension: Some(512),
            ..read(safari(), CaptureMode::Som)
        },
    );
    let same = TargetSnapshot::bound(Some(&som), safari());
    assert_eq!(same, TargetSnapshot { window: safari(), prefs: prefs(CaptureMode::Som, Some(512)), view: None });
    let other = TargetSnapshot::bound(Some(&som), notes());
    assert_eq!(other, TargetSnapshot { window: notes(), prefs: CapturePreferences::default(), view: None });
}

/// rust-only: #1245: TargetSnapshotState: degraded text-only vision (effectiveMode ax from none) keeps som preferredAfterMode
#[test]
fn a_degraded_text_only_vision_capture_keeps_som_after_an_action() {
    let degraded = TargetSnapshot::captured(None, read(safari(), CaptureMode::Ax));
    assert_eq!((degraded.prefs, degraded.screenshot()), (CapturePreferences::default(), None));
}

/// A run after `effects`, all of which must leave presses to send.
fn running(total: u32, effects: &[&str]) -> KeyRepeatRun {
    effects.iter().fold(KeyRepeatRun::start(total).unwrap(), |run, effect| match run.succeeded(effect) {
        KeyRepeatProgress::Running(next) => next,
        done @ KeyRepeatProgress::Completed { .. } => panic!("{effect} ended the repeat: {done:?}"),
    })
}

/// rust-only: #1245: KeyRepeatState: ready -> running -> completed for single and multi-step repeats
#[test]
fn a_repeat_runs_to_its_total() {
    assert!(KeyRepeatRun::start(0).is_err());
    assert_eq!(
        running(3, &["unverifiable", "confirmed"]).succeeded("confirmed"),
        KeyRepeatProgress::Completed { completed: 3, total: 3, stopped_early: None }
    );
}

/// rust-only: #1245: KeyRepeatState: stops early on suspected_noop or partial before the final step
#[test]
fn a_repeat_stops_early_on_suspected_noop_or_partial_before_the_final_step() {
    assert_eq!(
        running(4, &["confirmed"]).succeeded("suspected_noop"),
        KeyRepeatProgress::Completed { completed: 2, total: 4, stopped_early: Some(KeyRepeatStop::SuspectedNoop) }
    );
    assert_eq!(
        running(3, &[]).succeeded("partial"),
        KeyRepeatProgress::Completed { completed: 1, total: 3, stopped_early: Some(KeyRepeatStop::Partial) }
    );
    assert_eq!(
        running(1, &[]).succeeded("suspected_noop"),
        KeyRepeatProgress::Completed { completed: 1, total: 1, stopped_early: None },
        "nothing was left to stop"
    );
}

/// rust-only: #1245: KeyRepeatState: failure before first input vs partial failure after >=1 completed presses
#[test]
fn a_failure_after_a_press_is_partial() {
    assert_eq!(running(4, &[]).failed(), KeyRepeatFailure::BeforeInput);
    assert_eq!(running(4, &["confirmed", "confirmed"]).failed(), KeyRepeatFailure::Partial { completed: 2, total: 4 });
}

/// rust-only: #1245: shouldSkipPostActionWait skips intermediate repeat steps and any mutation with capture_after
#[test]
fn intermediate_presses_and_any_capture_after_skip_the_drivers_wait() {
    let at = |step: usize, total| running(total, &vec!["confirmed"; step]);
    for (step, total, capture_after, skips) in [
        (0, 1, false, false),
        (0, 1, true, true),
        (0, 4, false, true),
        (2, 4, false, true),
        (3, 4, false, false),
        (3, 4, true, true),
    ] {
        assert_eq!(at(step, total).skips_post_action_wait(capture_after), skips, "{step} of {total}, {capture_after}");
    }
}
