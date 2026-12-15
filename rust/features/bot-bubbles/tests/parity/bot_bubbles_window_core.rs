//! port-of: main/windows/bot-bubbles-window-core.test.ts

use aiden_feature_bot_bubbles::shared::{BotBubble, BotBubbleHost, BotBubblePlacement, BotBubbleRect, BotBubbleSide};
use aiden_feature_bot_bubbles::window_core::{
    BotBubbleOverlayOptionsInput, CoverWaits, KeyShortcutInput, OVERLAY_REBUILD_LIMIT, OVERLAY_REBUILD_WINDOW_MS,
    OverlayDisplay, OverlayFocusPort, OverlayFocusRelease, OverlayThrottlingInput, PendingTransitions,
    TRANSITION_STALE_MS, allow_overlay_rebuild, bot_bubble_overlay_window_options, bubble_display_id, capture_rect,
    displays_needing_overlay, grow_target_rect, is_zoom_shortcut, overlay_css_size, overlay_ignores_mouse,
    release_overlay_focus, scale_rect, should_disable_overlay_background_throttling, window_rect_to_overlay,
};

fn displays() -> [OverlayDisplay; 2] {
    [
        OverlayDisplay { id: 1, work_area: BotBubbleRect { x: 0.0, y: 25.0, width: 1440.0, height: 875.0 } },
        OverlayDisplay { id: 2, work_area: BotBubbleRect { x: 1440.0, y: -200.0, width: 1920.0, height: 1080.0 } },
    ]
}

fn bubbles(placements: &[Option<i64>]) -> Vec<BotBubble> {
    placements
        .iter()
        .enumerate()
        .map(|(index, &display_id)| BotBubble {
            bot_id: format!("b{index}"),
            placement: BotBubblePlacement { side: BotBubbleSide::Right, y: 0.2, display_id },
        })
        .collect()
}

/// ts: the overlay page is isolated, can't take focus from other apps, and covers its display's work area
#[test]
fn the_overlay_page_is_isolated_cant_take_focus_from_other_apps_and_covers_its_displays_work_area() {
    let ds = displays();
    let options = bot_bubble_overlay_window_options(&BotBubbleOverlayOptionsInput {
        preload: "/p.cjs".to_owned(),
        work_area: ds[1].work_area,
    });
    assert!(options.web_preferences.sandbox);
    assert!(options.web_preferences.context_isolation);
    assert!(!options.web_preferences.node_integration);
    assert!(!options.focusable);
    assert!(options.web_preferences.background_throttling);
    assert!(options.transparent);
    assert_eq!((options.x, options.y, options.width, options.height), (1440, -200, 1920, 1080));
}

/// ts: only displays with heads get an overlay, and only while the host is the overlay
#[test]
fn only_displays_with_heads_get_an_overlay_and_only_while_the_host_is_the_overlay() {
    let ds = displays();
    let mut only_two: Vec<i64> =
        displays_needing_overlay(&bubbles(&[Some(2), Some(2)]), BotBubbleHost::Overlay, &ds, 1).into_iter().collect();
    only_two.sort();
    assert_eq!(only_two, [2]);

    let mut one_and_two: Vec<i64> =
        displays_needing_overlay(&bubbles(&[None, Some(2)]), BotBubbleHost::Overlay, &ds, 1).into_iter().collect();
    one_and_two.sort();
    assert_eq!(one_and_two, [1, 2]);

    let fallback: Vec<i64> =
        displays_needing_overlay(&bubbles(&[Some(9)]), BotBubbleHost::Overlay, &ds, 1).into_iter().collect();
    assert_eq!(fallback, [1], "a missing display falls back to the primary");

    assert!(displays_needing_overlay(&bubbles(&[]), BotBubbleHost::Overlay, &ds, 1).is_empty());
    assert!(displays_needing_overlay(&bubbles(&[Some(1)]), BotBubbleHost::Window, &ds, 1).is_empty());
    assert!(displays_needing_overlay(&bubbles(&[Some(1)]), BotBubbleHost::Off, &ds, 1).is_empty());
    assert_eq!(bubble_display_id(Some(9), &ds, 1), 1);
    assert_eq!(bubble_display_id(Some(2), &ds, 1), 2);
}

/// ts: a rect in the main window maps into the overlay's own pixels
#[test]
fn a_rect_in_the_main_window_maps_into_the_overlays_own_pixels() {
    let ds = displays();
    let content = BotBubbleRect { x: 1500.0, y: 0.0, width: 1200.0, height: 800.0 };
    assert_eq!(
        window_rect_to_overlay(
            BotBubbleRect { x: 300.0, y: 50.0, width: 600.0, height: 700.0 },
            content,
            ds[1].work_area,
            1.0
        ),
        BotBubbleRect { x: 360.0, y: 250.0, width: 600.0, height: 700.0 }
    );
    assert_eq!(
        window_rect_to_overlay(
            BotBubbleRect { x: 10.0, y: 10.0, width: 100.0, height: 100.0 },
            content,
            ds[1].work_area,
            1.25
        ),
        BotBubbleRect { x: 72.5, y: 212.5, width: 125.0, height: 125.0 }
    );
    assert_eq!(
        grow_target_rect(content, ds[0].work_area),
        BotBubbleRect { x: 1500.0, y: -25.0, width: 1200.0, height: 800.0 }
    );
}

/// ts: the capture rect is clamped to the window and empty rects capture nothing
#[test]
fn the_capture_rect_is_clamped_to_the_window_and_empty_rects_capture_nothing() {
    assert_eq!(
        capture_rect(BotBubbleRect { x: -10.0, y: 20.4, width: 500.0, height: 5000.0 }, 400.0, 600.0),
        Some(BotBubbleRect { x: 0.0, y: 20.0, width: 400.0, height: 580.0 })
    );
    assert_eq!(capture_rect(BotBubbleRect { x: 500.0, y: 0.0, width: 10.0, height: 10.0 }, 400.0, 600.0), None);
}

/// ts: clicks pass through unless the pointer is over Aiden or a head is dragging
#[test]
fn clicks_pass_through_unless_the_pointer_is_over_aiden_or_a_head_is_dragging() {
    assert!(overlay_ignores_mouse(false, false));
    assert!(!overlay_ignores_mouse(true, false));
    assert!(!overlay_ignores_mouse(false, true));
}

/// ts: a crashing overlay is rebuilt a few times a minute, then left off
#[test]
fn a_crashing_overlay_is_rebuilt_a_few_times_a_minute_then_left_off() {
    let mut times: Vec<u64> = Vec::new();
    let mut results = Vec::new();
    for now in [0, 1_000, 2_000, 3_000] {
        let next = allow_overlay_rebuild(&times, now, OVERLAY_REBUILD_LIMIT, OVERLAY_REBUILD_WINDOW_MS);
        times = next.times;
        results.push(next.allowed);
    }
    assert_eq!(results, [true, true, true, false]);
    assert!(
        allow_overlay_rebuild(&times, 61_000, OVERLAY_REBUILD_LIMIT, OVERLAY_REBUILD_WINDOW_MS).allowed,
        "a minute later it may try again"
    );
}

/// ts: transitions wait for the page to listen, and stale ones are dropped
#[test]
fn transitions_wait_for_the_page_to_listen_and_stale_ones_are_dropped() {
    let mut pending = PendingTransitions::<&str>::new();
    assert_eq!(pending.offer("old", 0), None);
    assert_eq!(pending.offer("shrink", TRANSITION_STALE_MS), None);
    assert_eq!(pending.mark_ready(TRANSITION_STALE_MS + 10), vec!["shrink"]);
    assert_eq!(pending.offer("grow", 5_000), Some("grow"), "once listening, sent at once");
    pending.reset();
    assert_eq!(pending.offer("after reload", 6_000), None);
    assert_eq!(pending.mark_ready(6_100), vec!["after reload"]);
}

/// ts: a transition is sent at once only while the page listens
#[test]
fn a_transition_is_sent_at_once_only_while_the_page_listens() {
    let mut pending = PendingTransitions::<&str>::new();
    assert!(!pending.listening());
    pending.mark_ready(0);
    assert!(pending.listening());
    pending.reset();
    assert!(!pending.listening(), "a reloading page isn't asked to cover the chat");
}

enum PassMode {
    Passes,
    StaysFocused,
    Throws,
}

struct FakeOverlayWindow {
    focused: bool,
    mode: PassMode,
    log: Vec<String>,
}

impl OverlayFocusPort for FakeOverlayWindow {
    fn is_focused(&self) -> bool {
        self.focused
    }

    fn set_focusable(&mut self, focusable: bool) {
        self.log.push(format!("focusable:{focusable}"));
    }

    fn pass_key_on(&mut self) -> Result<(), String> {
        self.log.push("pass".to_owned());
        match self.mode {
            PassMode::Passes => {
                self.focused = false;
                Ok(())
            }
            PassMode::StaysFocused => Ok(()),
            PassMode::Throws => Err("no window".to_owned()),
        }
    }

    fn blur(&mut self) {
        self.log.push("blur".to_owned());
        self.focused = false;
    }
}

/// ts: closing a mini chat hands the keyboard on without taking the overlay off screen
#[test]
fn closing_a_mini_chat_hands_the_keyboard_on_without_taking_the_overlay_off_screen() {
    let mut key = FakeOverlayWindow { focused: true, mode: PassMode::Passes, log: Vec::new() };
    assert_eq!(release_overlay_focus(&mut key), OverlayFocusRelease::Passed);
    assert_eq!(key.log, ["focusable:false", "pass"]);

    let mut idle = FakeOverlayWindow { focused: false, mode: PassMode::Passes, log: Vec::new() };
    assert_eq!(release_overlay_focus(&mut idle), OverlayFocusRelease::Idle);
    assert_eq!(idle.log, ["focusable:false"]);
}

/// ts: an overlay that is still the key window after the hand-over is blurred, so typing never stays in it
#[test]
fn an_overlay_that_is_still_the_key_window_after_the_hand_over_is_blurred_so_typing_never_stays_in_it() {
    for mode in [PassMode::StaysFocused, PassMode::Throws] {
        let mut stuck = FakeOverlayWindow { focused: true, mode, log: Vec::new() };
        assert_eq!(release_overlay_focus(&mut stuck), OverlayFocusRelease::Blurred);
        assert_eq!(stuck.log, ["focusable:false", "pass", "blur"]);
        assert!(!stuck.is_focused());
    }
}

/// ts: main waits for the overlay that was asked to show the picture, and never for long
#[test]
fn main_waits_for_the_overlay_that_was_asked_to_show_the_picture_and_never_for_long() {
    let waits = CoverWaits::new();
    let answered = waits.start(11, 60_000);
    waits.settle(answered.cover, 12);
    assert!(!answered.is_settled(), "another page's answer doesn't count");
    waits.settle(answered.cover, 11);
    assert!(answered.is_settled());
    answered.wait();

    let silent = waits.start(11, 5);
    assert_ne!(silent.cover, answered.cover);
    silent.wait();
    waits.settle(silent.cover, 11);
}

/// ts: overlay sizes and rects are reported in the page's CSS pixels
#[test]
fn overlay_sizes_and_rects_are_reported_in_the_pages_css_pixels() {
    assert_eq!(
        overlay_css_size(BotBubbleRect { x: 0.0, y: 25.0, width: 1440.0, height: 875.0 }, 1.25),
        (1152.0, 700.0)
    );
    assert_eq!(
        scale_rect(BotBubbleRect { x: 10.0, y: 20.0, width: 100.0, height: 50.0 }, 2.0),
        BotBubbleRect { x: 5.0, y: 10.0, width: 50.0, height: 25.0 }
    );
    assert_eq!(overlay_css_size(BotBubbleRect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 }, 0.0), (100.0, 100.0));
}

/// ts: zoom shortcuts are recognised, typing is not
#[test]
fn zoom_shortcuts_are_recognised_typing_is_not() {
    let key = |k: &'static str, meta: bool| KeyShortcutInput { event_type: "keyDown", key: k, meta, control: false };
    assert!(is_zoom_shortcut(key("=", true)));
    assert!(is_zoom_shortcut(key("-", true)));
    assert!(is_zoom_shortcut(key("0", true)));
    assert!(!is_zoom_shortcut(key("=", false)));
    assert!(!is_zoom_shortcut(key("a", true)));
}

/// ts: overlay background throttling is disabled only during open chat, interaction, drag, or transitions
#[test]
fn overlay_background_throttling_is_disabled_only_during_open_chat_interaction_drag_or_transitions() {
    assert!(!should_disable_overlay_background_throttling(OverlayThrottlingInput {
        has_open_chat: false,
        interactive: false,
        dragging: false,
        transition_active: false,
    }));
    assert!(should_disable_overlay_background_throttling(OverlayThrottlingInput {
        has_open_chat: true,
        interactive: false,
        dragging: false,
        transition_active: false,
    }));
    assert!(should_disable_overlay_background_throttling(OverlayThrottlingInput {
        has_open_chat: false,
        interactive: true,
        dragging: false,
        transition_active: false,
    }));
    assert!(should_disable_overlay_background_throttling(OverlayThrottlingInput {
        has_open_chat: false,
        interactive: false,
        dragging: true,
        transition_active: false,
    }));
    assert!(should_disable_overlay_background_throttling(OverlayThrottlingInput {
        has_open_chat: false,
        interactive: false,
        dragging: false,
        transition_active: true,
    }));
}

#[test]
fn a_cover_wait_ends_on_time_however_late_it_is_waited_for() {
    let waits = CoverWaits::new();
    let late = waits.start(11, 20);
    // A longer wait nobody answers outlasts it.
    waits.start(11, 30).wait();
    assert!(late.is_settled(), "its time ran out");
    let asked = aiden_core::SystemClock::new();
    late.wait();
    assert!(
        aiden_core::Clock::monotonic(&asked) < std::time::Duration::from_millis(15),
        "the wait does not start over"
    );
}
