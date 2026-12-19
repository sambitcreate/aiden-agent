//! port-of: renderer/lib/assistant-motion-contract.test.ts
//!
//! The TS cases read CSS and component sources; here the corner pill is pressed and the dock's
//! surfaces are checked. The Scheduled view's cases are in `aiden-feature-scheduled`.

use aiden_feature_live::live_dock::{LIVE_PILL_PRESS_SCALE, LiveCornerPill, live_corner_pill};
use aiden_live::gemini_live::computer_use_bridge::LIVE_COMPUTER_USE_DESCRIPTION;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::test_look;

const TRIGGER: &str = "live-corner-trigger";

fn view(pill: &LiveCornerPill, _: &mut Cx<LiveCornerPill>) -> El {
    let (p, t) = test_look();
    live_corner_pill(pill, |_: &mut LiveCornerPill, _| {}, &p, &t)
}

fn mount(reduce_motion: bool) -> Harness<LiveCornerPill> {
    let pill = LiveCornerPill { reduce_motion, setup_completed: true, ..LiveCornerPill::default() };
    let mut h = Harness::mount(pill, view, (500.0, 200.0), true);
    h.settle();
    h
}

fn scale(h: &Harness<LiveCornerPill>) -> f32 {
    h.by_key(TRIGGER).expect("the Live pill").info.scale
}

/// ts: the Live pill trigger has tactile motion and a reduced-motion override
#[test]
fn the_live_pill_gives_way_under_a_press_unless_motion_is_reduced() {
    for (reduce_motion, pressed) in [(false, LIVE_PILL_PRESS_SCALE), (true, 1.0)] {
        let mut h = mount(reduce_motion);
        assert_eq!(scale(&h), 1.0);
        let (x, y) = h.by_key(TRIGGER).expect("the Live pill").center();
        h.rt.pointer_move(x, y);
        h.rt.frame(0.0);
        h.rt.pointer_down(x, y);
        h.advance(400.0);
        assert!((scale(&h) - pressed).abs() < 1e-3, "reduced {reduce_motion}: pressed at {}", scale(&h));
        h.rt.pointer_up(x, y);
        h.advance(400.0);
        assert!((scale(&h) - 1.0).abs() < 1e-3, "reduced {reduce_motion}: released at {}", scale(&h));
    }
}

/// ts: the dock has one trigger and no longer owns a competing composer
#[test]
fn the_dock_has_one_trigger_and_no_composer() {
    let h = mount(false);
    assert_eq!(h.all_by_role("button").len(), 1);
    assert!(h.all_by_role("textbox").is_empty(), "the dock has no text field of its own");
}

/// rust-only: Live's Computer Use description names scheduled tasks as something it may operate
#[test]
fn live_computer_use_may_create_or_review_scheduled_tasks() {
    assert!(LIVE_COMPUTER_USE_DESCRIPTION.contains("create or review scheduled tasks"));
}
