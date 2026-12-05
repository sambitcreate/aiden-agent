//! port-of: renderer/components/scroll-area-follow.test.tsx
//!
//! The TS tests drive `ScrollArea` with a fake scrollport whose height they grow chunk by chunk
//! and whose offset clamps like a browser's. Here the same scrollport drives the transcript's
//! [`FollowController`]: `rerender` is the layout pass after content changed, `move_to` is the
//! engine moving the viewport, and smooth jumps are recorded, landing where the test says.

use aiden_feature_transcript::follow::{
    FollowController, JumpMotion, Key, KeyTarget, ScrollPadding, Scrollport, Wheel, scrollbar_gutter,
};

const CLIENT_HEIGHT: f64 = 400.0;

struct Port {
    follow: FollowController,
    port: Scrollport,
    streaming: bool,
    reduced: bool,
    now: f64,
    smooth_targets: Vec<f64>,
}

impl Port {
    fn new(streaming: bool) -> Self {
        let port =
            Scrollport { scroll_height: 2_000.0, client_height: CLIENT_HEIGHT, scroll_top: 2_000.0 - CLIENT_HEIGHT };
        Self {
            follow: FollowController::new(&port),
            port,
            streaming,
            reduced: false,
            now: 0.0,
            smooth_targets: Vec::new(),
        }
    }

    fn top(&self) -> f64 {
        self.port.scroll_top
    }

    fn bottom(&self) -> f64 {
        self.port.scroll_height - CLIENT_HEIGHT
    }

    fn grow(&mut self, by: f64) {
        self.port.scroll_height += by;
    }

    /// The layout pass after a re-render.
    fn rerender(&mut self) {
        self.follow.content_changed(&mut self.port, self.streaming, self.now);
    }

    /// The engine moves the viewport (user scroll or a landing animation).
    fn move_to(&mut self, value: f64) {
        self.port.scroll_top = value.clamp(0.0, self.port.max_top());
        self.follow.scrolled(&self.port);
    }

    fn following(&self) -> bool {
        self.follow.following()
    }

    /// A wheel event; returns whether it was swallowed (`defaultPrevented`).
    fn wheel(&mut self, delta_y: f64, delta_x: f64, at: f64) -> bool {
        self.follow.wheel(&self.port, Wheel { delta_x, ..Wheel::up(delta_y, at) })
    }

    fn wait(&mut self, ms: f64) {
        self.now += ms;
        self.follow.tick(&mut self.port, self.streaming, self.now);
    }

    /// `findByRole("button", { name: "Scroll to bottom" })`: polls until the button shows (the
    /// offer starts at the first frame away from the end and shows after its delay).
    fn find_jump(&mut self) {
        self.wait(0.0);
        assert!(!self.follow.jump_visible(), "the button waits out its show delay");
        self.wait(200.0);
        assert!(self.follow.jump_visible(), "the Scroll to bottom button shows");
    }

    fn click_jump(&mut self) {
        if let JumpMotion::Smooth(target) = self.follow.jump(&mut self.port, self.streaming, self.reduced, self.now) {
            self.smooth_targets.push(target);
        }
    }

    fn scroll_end(&mut self) {
        self.follow.scroll_ended(&mut self.port);
    }

    fn key(&mut self, target: KeyTarget, key: &str, shift: bool) {
        self.follow.key(&self.port, Key { shift, ..Key::on(target, key) });
    }
}

/// ts: a streaming reply keeps the transcript on its last line, before the next paint
#[test]
fn a_streaming_reply_keeps_the_transcript_on_its_last_line() {
    let mut port = Port::new(true);
    for chunk in 2..=50 {
        // Lists and tables grow by whole rows; plain text by a line.
        port.grow(if chunk % 7 == 0 { 180.0 } else { 22.0 });
        port.rerender();
        // No frame has run yet: the settle happens in the layout pass itself.
        assert_eq!(port.top(), port.bottom(), "pinned after chunk {chunk}");
    }
    assert!(port.following());
    assert!(port.follow.owns_bottom_edge());
}

/// ts: a wheel-up keeps the reader's place while the reply grows, and the jump lands at the true bottom
#[test]
fn a_wheel_up_keeps_the_readers_place_and_the_jump_lands_at_the_true_bottom() {
    let mut port = Port::new(true);
    port.wheel(-120.0, 0.0, 0.0);
    port.move_to(300.0);
    assert!(!port.following());
    for _ in 2..=20 {
        port.grow(40.0);
        port.rerender();
    }
    port.wait(50.0);
    assert_eq!(port.top(), 300.0, "growth never pulls the reader back down");

    port.find_jump();
    port.click_jump();
    assert_eq!(port.top(), port.bottom(), "while streaming the jump snaps to the true bottom");
    assert!(port.following());

    port.grow(60.0);
    port.rerender();
    assert_eq!(port.top(), port.bottom(), "and the next chunk stays pinned");
    port.wait(0.0);
    assert!(!port.follow.jump_visible());
}

/// ts: a smooth jump that lands short of content added mid-animation is corrected
#[test]
fn a_smooth_jump_that_lands_short_is_corrected() {
    let mut port = Port::new(false);
    port.wheel(-120.0, 0.0, 0.0);
    port.move_to(200.0);
    port.find_jump();
    port.click_jump();
    assert_eq!(port.smooth_targets.len(), 1, "an idle jump animates");
    let bottom_when_clicked = port.bottom();

    // Content arrives while the animation runs; the jump does not fight it, and the animation
    // ends where the bottom used to be.
    port.grow(300.0);
    port.rerender();
    port.move_to(bottom_when_clicked);
    assert!(port.top() < port.bottom());
    port.scroll_end();
    assert_eq!(port.top(), port.bottom());
    assert!(port.following());
}

/// ts: a smooth jump still corrects when the content added mid-animation is within the re-arm band
#[test]
fn a_smooth_jump_still_corrects_within_the_re_arm_band() {
    let mut port = Port::new(false);
    port.wheel(-120.0, 0.0, 0.0);
    port.move_to(200.0);
    port.find_jump();
    port.click_jump();
    let bottom_when_clicked = port.bottom();

    // A single short line arrives, so the animation's last frames already sit close to the new
    // bottom before it stops at the old one.
    port.grow(30.0);
    port.rerender();
    port.move_to(bottom_when_clicked - 10.0);
    port.move_to(bottom_when_clicked);
    assert!(port.top() < port.bottom());
    port.scroll_end();
    assert_eq!(port.top(), port.bottom(), "the view does not rest a line short while following");
    assert!(port.following());
}

/// ts: with Reduce Motion the jump lands at the bottom at once
#[test]
fn with_reduce_motion_the_jump_lands_at_the_bottom_at_once() {
    let mut port = Port::new(false);
    port.reduced = true;
    port.wheel(-120.0, 0.0, 0.0);
    port.move_to(200.0);
    port.find_jump();
    port.click_jump();
    assert!(port.smooth_targets.is_empty(), "no animated scroll");
    assert_eq!(port.top(), port.bottom());
    assert!(port.following());
}

/// ts: wheel momentum from before a jump neither breaks follow nor drags the view
#[test]
fn wheel_momentum_from_before_a_jump_neither_breaks_follow_nor_drags_the_view() {
    let mut port = Port::new(true);
    port.wheel(-120.0, 0.0, 1_000.0);
    port.move_to(300.0);
    // The trackpad keeps coasting while the reader reaches for the jump button.
    for tick in 1..=5 {
        port.wheel(-20.0, 0.0, 1_000.0 + f64::from(tick) * 40.0);
    }
    port.find_jump();
    port.click_jump();
    assert_eq!(port.top(), port.bottom());

    assert!(port.wheel(-10.0, 0.0, 1_240.0), "a coasting tick is swallowed");
    assert!(port.following());

    // A fresh gesture after the wheel goes quiet is the reader's intent again.
    port.wheel(-120.0, 0.0, 1_600.0);
    assert!(!port.following());
}

/// ts: a sideways pan over a wide table or code block leaves follow alone
#[test]
fn a_sideways_pan_leaves_follow_alone() {
    let mut port = Port::new(true);
    port.wheel(-6.0, -140.0, 1_000.0);
    assert!(port.following());
    port.wheel(-120.0, -20.0, 2_000.0);
    assert!(!port.following(), "a mostly vertical gesture still reads back");
}

/// ts: a scrollbar press keeps follow until the thumb is dragged away, and re-arms on release near the end
#[test]
fn a_scrollbar_press_keeps_follow_until_the_thumb_is_dragged_away() {
    let mut port = Port::new(true);
    port.follow.scrollbar_down();
    port.follow.pointer_up(&mut port.port);
    assert!(port.following(), "a click on the scrollbar is not a reason to stop following");
    assert!(port.follow.owns_bottom_edge(), "following owns the bottom edge");

    port.follow.scrollbar_down();
    port.move_to(port.bottom() - 500.0);
    assert!(!port.following());
    assert!(!port.follow.owns_bottom_edge(), "a reader away from the end keeps scroll anchoring");
    port.grow(80.0);
    port.rerender();
    assert_eq!(port.top(), port.bottom() - 580.0, "growth does not pull the held thumb down");

    port.move_to(port.bottom() - 10.0);
    assert!(!port.following(), "still held: no re-arm yet");
    port.follow.pointer_up(&mut port.port);
    assert!(port.following(), "let go near the end");
}

/// ts: focus moving to an earlier message is not snapped back to the bottom
#[test]
fn focus_moving_to_an_earlier_message_is_not_snapped_back() {
    let mut port = Port::new(true);
    port.grow(40.0);
    port.rerender();
    assert_eq!(port.top(), port.bottom());
    // No wheel or key: the engine scrolls a focused earlier button into view.
    port.move_to(200.0);
    assert!(!port.following());
    port.grow(120.0);
    port.rerender();
    assert_eq!(port.top(), 200.0, "the focused message stays in view");
}

/// ts: a reading key on the page body only stops following in the pane pressed last
#[test]
fn a_reading_key_on_the_body_only_stops_following_in_the_pane_pressed_last() {
    let (mut left, mut right) = (Port::new(false), Port::new(false));
    right.follow.content_down();
    left.follow.other_pane_down();
    right.follow.pointer_up(&mut right.port);
    left.key(KeyTarget::Body, "PageUp", false);
    right.key(KeyTarget::Body, "PageUp", false);
    assert!(!right.following());
    assert!(left.following());
}

/// ts: scrolling inside a code block that can still scroll up leaves follow alone
#[test]
fn scrolling_inside_a_code_block_that_can_still_scroll_up_leaves_follow_alone() {
    let mut port = Port::new(false);
    let at = port.now;
    port.follow.wheel(&port.port, Wheel { nested_can_scroll_up: true, ..Wheel::up(-120.0, at) });
    assert!(port.following(), "the code block consumed that wheel");
    port.wheel(-120.0, 0.0, at);
    assert!(!port.following(), "once the code block is at its top, the transcript scrolls");
}

/// ts: reading keys break follow; typing in a field does not
#[test]
fn reading_keys_break_follow_typing_in_a_field_does_not() {
    let mut port = Port::new(false);
    port.key(KeyTarget::TextEntry, "PageUp", false);
    assert!(port.following());
    port.key(KeyTarget::Control, "End", false);
    assert!(port.following(), "a key toward the end is not a reason to stop following");
    // Shift+Space presses the focused button instead of scrolling up.
    port.key(KeyTarget::Control, " ", true);
    assert!(port.following(), "pressing a button is not reading upward");
    port.key(KeyTarget::Control, "PageUp", false);
    assert!(!port.following());
}

/// ts: follow re-arms only when the reader comes back down near the end
#[test]
fn follow_re_arms_only_when_the_reader_comes_back_down_near_the_end() {
    let mut port = Port::new(true);
    port.wheel(-120.0, 0.0, 0.0);
    port.move_to(port.bottom() - 30.0);
    assert!(!port.following(), "a small nudge up still counts as reading back");
    port.move_to(port.bottom() - 200.0);
    port.move_to(port.bottom() - 100.0);
    assert!(!port.following(), "coming back down but not near the end");
    port.move_to(port.bottom() - 20.0);
    assert!(port.following(), "within 40px of the end, heading down");
}

/// rust-only (narrowed from the TS case "the transcript reserves room for the overlaid toolbar, composer, and floating chrome"; the case is excluded in the ledger)
#[test]
fn the_transcript_reserves_room_for_the_overlaid_chrome() {
    let padding = ScrollPadding::new(52.0, 120.0, 56.0);
    assert_eq!(padding.top, 52.0);
    assert_eq!(padding.bottom, 176.0);
}

/// ts: growth deferred during a scrollbar hold snaps to the new bottom on release without movement
#[test]
fn growth_deferred_during_a_scrollbar_hold_snaps_on_release() {
    let mut port = Port::new(true);
    port.follow.scrollbar_down();
    let initial_bottom = port.bottom();
    port.grow(200.0);
    port.rerender();
    assert_eq!(port.top(), initial_bottom, "held thumb deferred the growth snap");
    port.follow.pointer_up(&mut port.port);
    assert_eq!(port.top(), port.bottom(), "release snaps to the new bottom after deferred growth");
    assert!(port.following(), "follow is still active after the snap");
}

/// ts: content growth between scrollbar press and first drag does not pin the viewport
#[test]
fn content_growth_between_scrollbar_press_and_first_drag_does_not_pin() {
    let mut port = Port::new(true);
    port.follow.scrollbar_down();
    let initial_bottom = port.bottom();
    port.grow(200.0);
    port.rerender();
    assert_eq!(port.top(), initial_bottom, "held thumb blocks growth snap");
    port.move_to(port.bottom() - 300.0);
    assert!(!port.following(), "dragging away from the end disables follow");
    port.follow.pointer_up(&mut port.port);
    assert_eq!(port.top(), port.bottom() - 300.0, "the drag moved the viewport away from the bottom");
}

/// ts: reading keys in a focused nested scrollable element leave transcript follow alone
#[test]
fn reading_keys_in_a_focused_nested_scroller_leave_follow_alone() {
    let mut port = Port::new(false);
    port.key(KeyTarget::NestedScroller, "PageUp", false);
    assert!(port.following(), "the nested element consumed the PageUp; transcript follow unchanged");
    port.grow(80.0);
    port.rerender();
    assert_eq!(port.top(), port.bottom(), "transcript stays pinned even after nested scroll");
}

/// rust-only (narrowed from the TS case "the jump button is centred on the chat column the composer uses, not on the scrollport box"; the case is excluded in the ledger)
#[test]
fn the_jump_button_layer_keeps_the_footers_scrollbar_gutter() {
    // The layer the button and the footer share ends at the classic scrollbar's gutter.
    assert_eq!(scrollbar_gutter(415.0, 400.0), 15.0);
    assert_eq!(scrollbar_gutter(400.0, 400.0), 0.0, "overlay scrollbars take no room");
}

/// ts: small scrolls chained from an embedded frame keep the reader's place while the reply grows
#[test]
fn small_chained_scrolls_keep_the_readers_place() {
    let mut port = Port::new(true);
    port.grow(40.0);
    port.rerender();
    let initial_bottom = port.bottom();
    // Input inside a sandboxed frame never reaches the wheel listeners; only the scroll chained
    // out to the transcript is observable.
    port.move_to(initial_bottom - 0.5);
    port.move_to(initial_bottom - 1.0);
    port.move_to(initial_bottom - 1.5);
    assert!(!port.following(), "fractional upward movement accumulates");
    port.grow(60.0);
    port.rerender();
    assert_eq!(port.top(), initial_bottom - 1.5, "the next layout does not undo that scroll");
    port.move_to(port.bottom());
    assert!(port.following(), "returning to the end resumes follow");
}

/// ts: small chained scrolls add up even when a streaming chunk lands between them
#[test]
fn small_chained_scrolls_add_up_across_a_streaming_chunk() {
    let mut port = Port::new(true);
    port.grow(40.0);
    port.rerender();
    port.move_to(port.bottom() - 0.5);
    port.move_to(port.bottom() - 1.0);
    assert!(port.following(), "one pixel up is not yet a decision to read");
    // A chunk arrives mid-gesture and the still-following view snaps to it.
    port.grow(60.0);
    port.rerender();
    assert_eq!(port.top(), port.bottom());
    port.move_to(port.bottom() - 0.5);
    assert!(!port.following(), "the movement before the chunk still counts");
    let place = port.top();
    port.grow(60.0);
    port.rerender();
    assert_eq!(port.top(), place, "the next chunk leaves the reader's place alone");
}

/// ts: opening another chat starts small upward movement over
#[test]
fn opening_another_chat_starts_small_upward_movement_over() {
    let mut port = Port::new(true);
    port.grow(40.0);
    port.rerender();
    port.move_to(port.bottom() - 0.75);
    assert!(port.following());
    port.grow(200.0);
    port.follow.reset(&mut port.port);
    port.rerender();
    assert_eq!(port.top(), port.bottom(), "the new chat opens at its last line");
    port.move_to(port.bottom() - 0.5);
    assert!(port.following(), "movement in the previous chat does not count toward this one");
}

/// ts: a content-height clamp after an embedded visual shrinks keeps live follow armed
#[test]
fn a_content_height_clamp_keeps_live_follow_armed() {
    let mut port = Port::new(true);
    port.grow(40.0);
    port.rerender();
    port.grow(-300.0);
    port.move_to(port.bottom());
    assert!(port.following(), "the browser clamped the offset; no reader navigation occurred");
    port.grow(80.0);
    port.rerender();
    assert_eq!(port.top(), port.bottom());
}
