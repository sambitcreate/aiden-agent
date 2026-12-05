//! port-of: renderer/lib/scroll-follow.test.ts

use aiden_transcript_core::follow::{
    FollowEvent, FollowIntent, FollowState, INITIAL_FOLLOW_STATE, OverflowList, WHEEL_GESTURE_QUIET_MS,
    distance_from_scroll_bottom, follow_ignores_wheel, follow_needs_snap, follow_reducer, is_at_scroll_bottom,
    is_away_scroll_key, is_user_scroll_key, pin_overflow_list_to_end, should_follow_scroll_bottom,
    should_offer_jump_to_bottom, should_pin_after_content_growth,
};

fn run(events: &[FollowEvent], from: FollowState) -> FollowState {
    events.iter().fold(from, |state, event| follow_reducer(state, *event))
}

fn fresh(events: &[FollowEvent]) -> FollowState {
    run(events, INITIAL_FOLLOW_STATE)
}

fn wheel_up(at: f64) -> FollowEvent {
    FollowEvent::UserIntent { intent: FollowIntent::WheelUp, at, can_scroll_up: true }
}

fn settle(distance: f64) -> FollowEvent {
    FollowEvent::Settle { distance, scroll_top: None, ended: false }
}

fn settle_at(distance: f64, scroll_top: f64) -> FollowEvent {
    FollowEvent::Settle { distance, scroll_top: Some(scroll_top), ended: false }
}

fn resize(distance: f64) -> FollowEvent {
    FollowEvent::ContentResize { distance, scroll_top: None }
}

/// ts: distance from the trailing edge is the unconsumed overflow
#[test]
fn distance_from_the_trailing_edge_is_the_unconsumed_overflow() {
    assert_eq!(distance_from_scroll_bottom(1200.0, 400.0, 800.0), 0.0);
    assert_eq!(distance_from_scroll_bottom(1200.0, 400.0, 0.0), 800.0);
}

/// ts: follow latch stays on within the idle slop and off once the reader leaves it
#[test]
fn follow_latch_stays_on_within_the_idle_slop_and_off_once_the_reader_leaves_it() {
    assert!(is_at_scroll_bottom(0.0, None));
    assert!(is_at_scroll_bottom(23.0, None));
    assert!(!is_at_scroll_bottom(24.0, None));
    assert!(should_follow_scroll_bottom(true, true));
    assert!(!should_follow_scroll_bottom(true, false));
    assert!(!should_follow_scroll_bottom(false, true));
    assert!(should_pin_after_content_growth(true));
    assert!(!should_pin_after_content_growth(false));
}

/// ts: streaming growth larger than the old slop never turns follow off
#[test]
fn streaming_growth_larger_than_the_old_slop_never_turns_follow_off() {
    let state = fresh(&[resize(320.0), settle(320.0), resize(900.0)]);
    assert!(state.following);
    assert!(follow_needs_snap(&state));
    assert!(!should_offer_jump_to_bottom(&state, true));
}

/// ts: an upward wheel with overflow turns follow off, and growth never turns it back on
#[test]
fn an_upward_wheel_with_overflow_turns_follow_off_and_growth_never_turns_it_back_on() {
    let away = fresh(&[wheel_up(1_000.0), settle(60.0)]);
    assert!(!away.following);
    let grown = run(&[resize(400.0), settle(400.0)], away);
    assert!(!grown.following);
    assert!(!follow_needs_snap(&grown));
    assert!(should_offer_jump_to_bottom(&grown, true));
}

/// ts: an upward wheel that cannot scroll leaves follow on
#[test]
fn an_upward_wheel_that_cannot_scroll_leaves_follow_on() {
    let state = fresh(&[FollowEvent::UserIntent { intent: FollowIntent::WheelUp, at: 1_000.0, can_scroll_up: false }]);
    assert!(state.following);
}

/// ts: a small upward nudge inside the re-arm band does not immediately re-arm
#[test]
fn a_small_upward_nudge_inside_the_re_arm_band_does_not_immediately_re_arm() {
    assert!(!fresh(&[wheel_up(1_000.0), settle(10.0), settle(22.0)]).following);
}

/// ts: returning toward the bottom re-arms follow within 40px
#[test]
fn returning_toward_the_bottom_re_arms_follow_within_40px() {
    let away = fresh(&[wheel_up(1_000.0), settle(500.0)]);
    assert!(!run(&[settle(120.0)], away).following);
    assert!(!run(&[settle(41.0)], away).following);
    assert!(run(&[settle(39.0)], away).following);
}

/// ts: a jump survives momentum from the gesture that was coasting when it was pressed
#[test]
fn a_jump_survives_momentum_from_the_gesture_that_was_coasting_when_it_was_pressed() {
    let mut state = fresh(&[wheel_up(1_000.0), wheel_up(1_016.0), settle(700.0)]);
    assert!(!state.following);
    state = run(&[FollowEvent::Jump { smooth: false }, resize(0.0)], state);
    assert!(follow_ignores_wheel(&state, 1_032.0));
    state = run(&[wheel_up(1_032.0), wheel_up(1_048.0), wheel_up(1_064.0)], state);
    assert!(state.following, "coasting momentum is not a new intent");
    let later = 1_064.0 + WHEEL_GESTURE_QUIET_MS + 1.0;
    assert!(!follow_ignores_wheel(&state, later));
    assert!(!run(&[wheel_up(later)], state).following);
}

/// ts: a jump with no prior wheel still honours the next upward gesture
#[test]
fn a_jump_with_no_prior_wheel_still_honours_the_next_upward_gesture() {
    assert!(!fresh(&[FollowEvent::Jump { smooth: false }, wheel_up(5_000.0)]).following);
}

/// ts: a smooth jump stays latched through its own animation samples
#[test]
fn a_smooth_jump_stays_latched_through_its_own_animation_samples() {
    let mut state = fresh(&[wheel_up(1_000.0), settle(800.0), FollowEvent::Jump { smooth: true }]);
    assert!(state.following);
    assert!(state.jump_pending);
    state = run(&[settle(500.0), resize(540.0)], state);
    assert!(state.following);
    assert!(!should_offer_jump_to_bottom(&state, false));
    assert!(!follow_needs_snap(&state), "no snap fights an animation in flight");
    state = run(&[FollowEvent::Settle { distance: 140.0, scroll_top: None, ended: true }], state);
    assert!(!state.jump_pending);
    assert!(follow_needs_snap(&state));
}

/// ts: a gesture during a smooth jump releases it (PR #250)
#[test]
fn a_gesture_during_a_smooth_jump_releases_it_pr_250() {
    let jumping = fresh(&[wheel_up(1_000.0), settle(800.0), FollowEvent::Jump { smooth: true }]);
    let aborted = run(&[wheel_up(3_000.0), settle(820.0)], jumping);
    assert_eq!((aborted.following, aborted.jump_pending), (false, false));
    let releases = [
        ("drag", FollowEvent::UserIntent { intent: FollowIntent::Drag, at: 3_000.0, can_scroll_up: false }),
        ("key", FollowEvent::UserIntent { intent: FollowIntent::Key, at: 3_000.0, can_scroll_up: false }),
        ("scrollbar", FollowEvent::ScrollbarHold),
    ];
    for (intent, event) in releases {
        let released = run(&[event], jumping);
        assert_eq!((released.following, released.jump_pending), (true, false), "{intent}");
    }
}

/// ts: pressing the scrollbar without moving it keeps follow
#[test]
fn pressing_the_scrollbar_without_moving_it_keeps_follow() {
    let state = fresh(&[
        settle_at(0.0, 1_600.0),
        FollowEvent::ScrollbarHold,
        settle_at(0.0, 1_600.0),
        FollowEvent::ScrollbarRelease { distance: 0.0 },
    ]);
    assert!(state.following);
    assert!(!state.scrollbar_held);
}

/// ts: dragging the scrollbar away stops follow, and only letting go near the end re-arms it
#[test]
fn dragging_the_scrollbar_away_stops_follow_and_only_letting_go_near_the_end_re_arms_it() {
    let dragging = fresh(&[settle_at(0.0, 1_600.0), FollowEvent::ScrollbarHold, settle_at(600.0, 1_000.0)]);
    assert!(!dragging.following);
    let back = run(&[settle_at(10.0, 1_590.0)], dragging);
    assert!(!back.following);
    assert!(run(&[FollowEvent::ScrollbarRelease { distance: 10.0 }], back).following);
    assert!(!run(&[FollowEvent::ScrollbarRelease { distance: 600.0 }], dragging).following);
}

/// ts: a following viewport carried well above its pinned place has left the bottom
#[test]
fn a_following_viewport_carried_well_above_its_pinned_place_has_left_the_bottom() {
    let pinned = fresh(&[FollowEvent::ContentResize { distance: 0.0, scroll_top: Some(1_600.0) }]);
    assert!(run(&[settle_at(500.0, 1_600.0)], pinned).following);
    let moved = run(&[settle_at(900.0, 700.0)], pinned);
    assert!(!moved.following);
    assert!(!follow_needs_snap(&moved));
    assert!(run(&[settle_at(30.0, 1_570.0)], pinned).following);
}

/// ts: a smooth jump's own animation is never mistaken for a move away
#[test]
fn a_smooth_jump_s_own_animation_is_never_mistaken_for_a_move_away() {
    let jumping = fresh(&[
        FollowEvent::ContentResize { distance: 0.0, scroll_top: Some(1_600.0) },
        wheel_up(1_000.0),
        settle_at(900.0, 700.0),
        FollowEvent::Jump { smooth: true },
        settle_at(500.0, 1_100.0),
    ]);
    assert!(jumping.following);
    let landed = run(&[FollowEvent::Settle { distance: 0.0, scroll_top: Some(1_600.0), ended: true }], jumping);
    assert!(landed.following);
    assert_eq!(landed.pinned_top, Some(1_600.0));
}

/// ts: the jump button waits for a larger distance while streaming
#[test]
fn the_jump_button_waits_for_a_larger_distance_while_streaming() {
    let away = fresh(&[wheel_up(1_000.0), settle(120.0)]);
    assert!(should_offer_jump_to_bottom(&away, false));
    assert!(!should_offer_jump_to_bottom(&away, true));
    assert!(should_offer_jump_to_bottom(&run(&[settle(300.0)], away), true));
}

/// ts: opening another conversation re-arms follow
#[test]
fn opening_another_conversation_re_arms_follow() {
    let away = fresh(&[wheel_up(1_000.0), settle(900.0)]);
    assert_eq!(run(&[FollowEvent::Reset], away), INITIAL_FOLLOW_STATE);
}

/// ts: only scrolling keys count as a user interruption
#[test]
fn only_scrolling_keys_count_as_a_user_interruption() {
    for key in ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "] {
        assert!(is_user_scroll_key(key), "{key}");
    }
    for key in ["a", "Enter", "Tab", "Escape", "ArrowLeft"] {
        assert!(!is_user_scroll_key(key), "{key}");
    }
}

/// ts: only keys that page toward the start count as moving away
#[test]
fn only_keys_that_page_toward_the_start_count_as_moving_away() {
    for key in ["ArrowUp", "PageUp", "Home"] {
        assert!(is_away_scroll_key(key, false), "{key}");
    }
    for key in ["ArrowDown", "PageDown", "End", " "] {
        assert!(!is_away_scroll_key(key, false), "{key}");
    }
    assert!(is_away_scroll_key(" ", true), "Shift+Space pages up");
}

/// ts: opening a long task list pins to the latest rows
#[test]
fn opening_a_long_task_list_pins_to_the_latest_rows() {
    let mut list = OverflowList { scroll_height: 840.0, scroll_top: 0.0 };
    pin_overflow_list_to_end(Some(&mut list));
    assert_eq!(list.scroll_top, 840.0);
    pin_overflow_list_to_end(None);
}
