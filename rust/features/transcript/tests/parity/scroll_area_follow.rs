//! port-of: renderer/components/scroll-area-follow.test.tsx
//!
//! The TS tests drive `ScrollArea` with a fake scrollport whose height they grow chunk by chunk
//! and whose offset clamps like a browser's. Here the same scrollport drives the transcript's
//! [`FollowController`]: `rerender` is the layout pass after content changed, `move_to` is the
//! engine moving the viewport, and smooth jumps are recorded, landing where the test says.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::follow::{
    FollowController, JumpMotion, Key, KeyTarget, ScrollPadding, Scrollport, Wheel, scrollbar_gutter,
};
use aiden_feature_transcript::list::{
    CHAT_COLUMN_MAX_W, FOOTER_KEY, JUMP_COLUMN_KEY, JUMP_LAYER_KEY, SCROLL_KEY, STACK_KEY, STACK_PADDING_Y,
    TOOLBAR_KEY, TRANSCRIPT_KEY, column_gutter,
};
use aiden_feature_transcript::{TranscriptChrome, TranscriptHost, sync, view_with_chrome};
use aiden_rune_test::Harness;
use aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;
use rune::{Cx, El, col, row, text};
use serde_json::json;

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

struct ChromeView {
    host: FakeHost,
    toolbar_height: Option<f32>,
    footer_height: Option<f32>,
}

aiden_feature_transcript::delegate_transcript_host!(ChromeView, host);

fn chrome_view(s: &ChromeView, cx: &mut Cx<ChromeView>) -> El {
    let layer_w = cx.layout_size(TRANSCRIPT_KEY).map_or(415.0, |sz| sz[0]) - s.chrome_insets().scrollbar_gutter;
    let toolbar = s.toolbar_height.map(|h| row().h(h).w_full().child(text("Chat title")));
    let footer = s.footer_height.map(|h| {
        row().w_full().justify_center().child(
            col()
                .key("composer-col")
                .w_full()
                .max_w(CHAT_COLUMN_MAX_W)
                .px(column_gutter(layer_w))
                .h(h)
                .child(text("Composer")),
        )
    });
    view_with_chrome(s, cx, TranscriptChrome { toolbar, footer, lead: None })
}

fn by_key<S>(h: &Harness<S>, key: &str) -> rune::ElementInfo {
    h.by_key(key).unwrap_or_else(|| panic!("missing element {key}")).info
}

fn by_text<S>(h: &Harness<S>, needle: &str) -> rune::ElementInfo {
    h.elements()
        .into_iter()
        .find(|e| !e.inert && e.text.as_deref() == Some(needle))
        .unwrap_or_else(|| panic!("missing text {needle:?}"))
}

fn is_descendant(child: &rune::ElementInfo, ancestor: &rune::ElementInfo) -> bool {
    child.path.starts_with(&format!("{}/", ancestor.path))
}

/// ts: the transcript reserves room for the overlaid toolbar, composer, and floating chrome
#[test]
fn the_transcript_reserves_room_for_the_overlaid_chrome() {
    let padding = ScrollPadding::new(52.0, 120.0, 56.0);
    assert_eq!(padding.top, 52.0);
    assert_eq!(padding.bottom, 176.0);

    let mut host = FakeHost::new(
        "chat-chrome",
        FakeHost::messages(json!([
            { "id": "user-1", "role": "user", "content": "Last transcript row", "createdAt": 1 }
        ])),
    );
    host.insets.content_bottom_offset = 56.0;
    sync(&mut host);
    let mut h = Harness::mount(
        ChromeView { host, toolbar_height: Some(52.0), footer_height: Some(120.0) },
        chrome_view,
        (900.0, 600.0),
        false,
    );
    h.settle();

    let scroll = by_key(&h, SCROLL_KEY);
    let stack = by_key(&h, STACK_KEY);
    let toolbar = by_key(&h, TOOLBAR_KEY);
    let footer = by_key(&h, FOOTER_KEY);
    let row_el = by_key(&h, "message:user-1");
    let title = by_text(&h, "Chat title");
    let composer = by_text(&h, "Composer");

    assert!((toolbar.rect[3] - 52.0).abs() < 0.5, "toolbar height {:?}", toolbar.rect);
    assert!((footer.rect[3] - 120.0).abs() < 0.5, "footer height {:?}", footer.rect);
    let top_inset = row_el.rect[1] - stack.rect[1];
    let bottom_inset = (stack.rect[1] + stack.rect[3]) - (row_el.rect[1] + row_el.rect[3]);
    assert!((top_inset - (52.0 + STACK_PADDING_Y)).abs() < 1.0, "top inset {top_inset} vs {}", 52.0 + STACK_PADDING_Y);
    assert!(
        (bottom_inset - (120.0 + 56.0 + STACK_PADDING_Y)).abs() < 1.0,
        "bottom inset {bottom_inset} vs {}",
        120.0 + 56.0 + STACK_PADDING_Y
    );
    assert!(!is_descendant(&composer, &scroll), "the composer is not scrolled away");
    assert!(!is_descendant(&title, &scroll), "the toolbar is outside the scrollport");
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

/// ts: the jump button is centred on the chat column the composer uses, not on the scrollport box
#[test]
fn the_jump_button_layer_keeps_the_footers_scrollbar_gutter() {
    // The layer the button and the footer share ends at the classic scrollbar's gutter.
    assert_eq!(scrollbar_gutter(415.0, 400.0), 15.0);
    assert_eq!(scrollbar_gutter(400.0, 400.0), 0.0, "overlay scrollbars take no room");

    let messages: Vec<_> = (0..24)
        .map(|i| {
            json!({
                "id": format!("m-{i}"),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("chunk {i} with enough text to overflow the viewport"),
                "createdAt": i + 1
            })
        })
        .collect();
    let mut host = FakeHost::new("chat-jump", FakeHost::messages(json!(messages)));
    host.reduced = true;
    host.insets.scrollbar_gutter = 15.0;
    sync(&mut host);
    let mut h = Harness::mount(
        ChromeView { host, toolbar_height: None, footer_height: Some(64.0) },
        chrome_view,
        (415.0, 400.0),
        false,
    );
    h.settle();

    // Scroll to the top of the conversation so the viewport stands far above the bottom.
    h.update(|_, tx| tx.scroll_to_y(SCROLL_KEY, 0.0));
    h.advance(50.0);
    h.update(|s, _| {
        s.host.now += JUMP_BUTTON_SHOW_DELAY_MS;
        sync(&mut s.host);
    });
    h.advance(50.0);

    let jump = h.by_role("button", "Scroll to bottom").expect("Scroll to bottom button shows");
    let scroll = by_key(&h, SCROLL_KEY);
    let column = by_key(&h, JUMP_COLUMN_KEY);
    let layer = by_key(&h, JUMP_LAYER_KEY);
    let footer_layer = by_key(&h, FOOTER_KEY);
    let composer_col = by_key(&h, "composer-col");

    assert!(is_descendant(&jump.info, &column), "the button sits inside the chat column wrapper");
    assert!(!is_descendant(&column, &scroll), "the column floats over the scrollport, like the footer");

    let layer_right = layer.rect[0] + layer.rect[2];
    let footer_right = footer_layer.rect[0] + footer_layer.rect[2];
    assert!((layer_right - footer_right).abs() < 0.5, "button layer {layer_right} vs footer {footer_right}");
    assert!((415.0 - footer_right - 15.0).abs() < 0.5, "15px scrollbar gutter kept: {footer_right}");

    let jump_cx = jump.info.rect[0] + jump.info.rect[2] / 2.0;
    let composer_cx = composer_col.rect[0] + composer_col.rect[2] / 2.0;
    let scroll_cx = scroll.rect[0] + scroll.rect[2] / 2.0;
    assert!((jump_cx - composer_cx).abs() < 0.5, "centred on composer column ({jump_cx} vs {composer_cx})");
    assert!((jump_cx - scroll_cx).abs() > 5.0, "not centred on the full scrollport ({jump_cx} vs {scroll_cx})");

    h.focus("transcript-jump");
    assert_eq!(h.focused().as_deref(), Some("transcript-jump"), "still reachable by keyboard");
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

/// ts: a body replacement stays reachable while the transcript and footer behind it are hidden
#[test]
fn a_body_replacement_stays_reachable_while_the_transcript_and_footer_behind_it_are_hidden() {
    use aiden_feature_transcript::{TranscriptChrome, view_with_chrome};

    let mut fake = FakeHost::new(
        "covered-chat",
        FakeHost::messages(json!([{ "id": "m1", "role": "user", "content": "chunk 0", "createdAt": 1 }])),
    );
    fake.body_replacement = Some(std::rc::Rc::new(|| {
        rune::el()
            .key("back-to-main-chat")
            .role("button")
            .label("Back to main chat")
            .focusable(true)
            .child(rune::text("Back to main chat"))
    }));
    sync(&mut fake);
    let mut h = Harness::mount(
        fake,
        |s, cx| {
            view_with_chrome(
                s,
                cx,
                TranscriptChrome {
                    lead: None,
                    toolbar: None,
                    footer: Some(
                        rune::el()
                            .key("send-msg-footer")
                            .role("button")
                            .label("Send message")
                            .focusable(true)
                            .child(rune::text("Send message")),
                    ),
                },
            )
        },
        (800.0, 500.0),
        false,
    );
    h.settle();

    let back = h.by_role("button", "Back to main chat").expect("replacement is reachable");
    assert!(!back.info.inert, "replacement is not inside an inert subtree");
    h.focus(back.key());
    assert_eq!(h.focused().as_deref(), Some("back-to-main-chat"));

    let scroll = h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(SCROLL_KEY))
        .expect("transcript scrollport stays mounted behind the replacement");
    assert!(scroll.inert, "the transcript scrollport behind the replacement is inert/hidden");
    assert!(
        h.by_role("log", "").is_none() && h.by_key(SCROLL_KEY).is_none(),
        "scrollport hidden from a11y/interaction"
    );
    assert!(h.by_role("button", "Send message").is_none(), "the footer is hidden");
}

/// ts: hover cards and tooltips in a covered transcript stay closed, and the replacement's own still open
#[test]
fn hover_cards_and_tooltips_in_a_covered_transcript_stay_closed_and_replacements_open() {
    use std::rc::Rc;

    use aiden_feature_transcript::fakes::FakeHost;
    use rune::{el, text};

    let mut fake = FakeHost::new(
        "covered-chat",
        FakeHost::messages(json!([
            { "id": "m1", "role": "assistant", "content": "Copy me.", "createdAt": 1 }
        ])),
    );
    fake.reduced = true;
    let mut h = Harness::mount(fake, crate::support::view, (900.0, 600.0), false);
    // The open chat is synced before the reader reaches it, so later syncs keep hover state.
    crate::support::change(&mut h, |_| {});
    h.settle();

    // Uncovered: focusing Copy opens its tooltip (a hover surface of the transcript).
    let copy = h.by_role("button", "Copy message").expect("the Copy action");
    let copy_key = copy.key().to_owned();
    h.focus(&copy_key);
    h.settle();
    assert_eq!(help(&h, &copy_key).as_deref(), Some("Copy message"), "uncovered, the tooltip shows");
    crate::support::change(&mut h, |_| {});
    h.settle();
    assert_eq!(help(&h, &copy_key).as_deref(), Some("Copy message"), "an ordinary sync keeps it open");

    // Covered by a body replacement: the transcript's tooltip stays closed.
    crate::support::change(&mut h, |s| {
        s.body_replacement = Some(Rc::new(|| {
            el().key("back-to-main-chat")
                .role("button")
                .label("Back to main chat")
                .focusable(true)
                .help("Back to main chat (Esc)")
                .child(text("Back to main chat"))
        }));
    });
    h.settle();
    assert_eq!(help(&h, &copy_key), None, "the covered transcript's tooltip stays closed");

    // The replacement is its own surface: its tooltip shows.
    let back = raw(&h, "back-to-main-chat").expect("the replacement is reachable");
    assert!(!back.inert, "the replacement is not inside an inert subtree");
    assert_eq!(back.help.as_deref(), Some("Back to main chat (Esc)"), "the replacement's own tooltip shows");
}

/// ts: ${name} opened from a covered transcript is a surface of its own, and its tooltips show
#[test]
fn surface_opened_from_a_covered_transcript_is_a_surface_of_its_own_and_its_tooltips_show() {
    use std::rc::Rc;

    use aiden_feature_transcript::fakes::FakeHost;
    use aiden_feature_transcript::hover_surfaces::HoverSurfaceScope;
    use aiden_theme::Scheme;
    use aiden_ui::Motion;
    use aiden_ui::components::overlay::{self, AlertFrame, DialogFrame, DialogLayer, DialogSize, DialogState};
    use aiden_ui::{Pal, Type};
    use rune::{el, text};

    // The transcript renders an overlay opened from it with `own_surface()`, so a hover surface
    // inside it is uncovered even while the transcript behind it is covered.
    fn surface_tip(key: &str, scope: HoverSurfaceScope, p: &Pal, t: &Type) -> El {
        let button = el()
            .key(key.to_owned())
            .role("button")
            .label("Copy reply")
            .focusable(true)
            .child(text("Copy reply").font(t.small).color(p.text));
        if scope.suppressed { button } else { button.help("Copies the reply") }
    }
    fn surface(name: &'static str, scope: HoverSurfaceScope) -> El {
        let (p, t) = (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0));
        let motion = Motion::new(true);
        let viewport = (900.0, 600.0);
        match name {
            "a popover" => overlay::popover::<FakeHost>(
                "surface-popover",
                "back-to-main-chat",
                surface_tip("surface-tip", scope, &p, &t),
                4.0,
                |_: &mut FakeHost, _tx| {},
                &motion,
                &p,
            ),
            "a dialog" => overlay::dialog::<FakeHost>(
                DialogFrame {
                    key: "surface-dialog",
                    title: "Reply details",
                    description: None,
                    size: DialogSize::Default,
                    layer: DialogLayer::Modal,
                    viewport,
                },
                &DialogState::new(),
                surface_tip("surface-tip", scope, &p, &t),
                None,
                |_: &mut FakeHost, _tx| {},
                &motion,
                &p,
                &t,
            ),
            "an alert dialog" => overlay::alert_dialog::<FakeHost>(
                AlertFrame {
                    key: "surface-alert",
                    title: "Delete reply?",
                    description: None,
                    layer: DialogLayer::Modal,
                    viewport,
                },
                &DialogState::new(),
                Some(surface_tip("surface-tip", scope, &p, &t)),
                el().key("surface-alert-cancel").role("button").label("Delete").focusable(true),
                |_: &mut FakeHost, _tx| {},
                &motion,
                &p,
                &t,
            ),
            other => panic!("unknown surface {other}"),
        }
    }

    for name in ["a popover", "a dialog", "an alert dialog"] {
        let mut fake = FakeHost::new(
            "covered-chat",
            FakeHost::messages(json!([
                { "id": "m1", "role": "assistant", "content": "Copy me.", "createdAt": 1 }
            ])),
        );
        fake.reduced = true;
        fake.body_replacement =
            Some(Rc::new(|| el().key("back-to-main-chat").role("button").label("Back to main chat").focusable(true)));
        fake.hover_surface = Some(Rc::new(move |scope| surface(name, scope)));
        let mut h = Harness::mount(fake, crate::support::view, (900.0, 600.0), false);
        h.settle();

        // The transcript behind it is covered and its own Copy tooltip stays closed...
        assert_eq!(help(&h, "reply:start-actions-copy"), None, "{name}: the transcript stays covered");
        // ...while the surface's own tooltip shows.
        let tip = raw(&h, "surface-tip").unwrap_or_else(|| panic!("{name}: the surface's control"));
        assert_eq!(tip.help.as_deref(), Some("Copies the reply"), "{name}: tooltips inside its own surface still show");
    }
}

/// ts: a side panel floating over the conversation closes its open cards once, and the visible strip shows them again
#[test]
fn a_side_panel_floating_over_the_conversation_closes_open_cards_once_and_strip_shows_them_again() {
    use aiden_feature_transcript::fakes::FakeHost;

    let mut fake = FakeHost::new(
        "floating-chat",
        FakeHost::messages(json!([
            { "id": "m1", "role": "assistant", "content": "Copy me.", "createdAt": 1 }
        ])),
    );
    fake.reduced = true;
    fake.snapshot.can_fork = true;
    let mut h = Harness::mount(fake, crate::support::view, (900.0, 600.0), false);
    // The app syncs the transcript before the reader can reach it: the open chat is settled, so
    // a later sync keeps its hover state unless a panel floats in.
    crate::support::change(&mut h, |_| {});
    h.settle();
    let copy = h.by_role("button", "Copy message").expect("the Copy action");
    let copy_key = copy.key().to_owned();
    h.focus(&copy_key);
    h.settle();
    assert_eq!(help(&h, &copy_key).as_deref(), Some("Copy message"), "before the panel floats, the tooltip is open");
    // An ordinary sync with nothing floating leaves the tooltip open.
    crate::support::change(&mut h, |_| {});
    h.settle();
    assert_eq!(help(&h, &copy_key).as_deref(), Some("Copy message"), "nothing floats in, the tooltip stays");

    // Quick View floats over the conversation: the entering edge closes the open tooltip once.
    crate::support::change(&mut h, |s| s.floating_panel = true);
    h.settle();
    assert_eq!(help(&h, &copy_key), None, "the panel floating in closes the tooltip");

    // With the panel still floating, blur then focus the visible strip: its tooltip opens again.
    let fork = h.by_role("button", "Fork from here").expect("the Fork action");
    h.focus(fork.key());
    h.focus(&copy_key);
    h.settle();
    assert_eq!(
        help(&h, &copy_key).as_deref(),
        Some("Copy message"),
        "with the panel still floating, the strip's tooltip opens again"
    );
}

/// The tooltip (`help`) of the element keyed `key`, including inert ones.
fn help<S>(h: &Harness<S>, key: &str) -> Option<String> {
    raw(h, key).and_then(|e| e.help)
}

/// The element keyed `key` from the raw tree (inert elements included).
fn raw<S>(h: &Harness<S>, key: &str) -> Option<rune::ElementInfo> {
    h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}
