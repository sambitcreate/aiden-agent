//! `ScrollArea`'s follow wiring (`renderer/components/ui.tsx`): which reader inputs end follow,
//! when growth snaps, when a jump animates, and when the jump button shows (transcript.md 2.5).
//!
//! The decisions are `aiden_transcript_core::follow::follow_reducer`'s; this controller owns the
//! inputs around it, the way the TS component's handlers do: wheel and key filtering, scrollbar
//! holds, upward drift from chained scrolls, scroll-end settling, the 150 ms jump-button delay
//! and the 1 s settle fallback. The Rune scroller reports positions into it (`scrolled`,
//! `content_changed`) and applies the snaps it makes to [`Scrollport::scroll_top`].

use aiden_transcript_core::follow::{
    FollowEvent, FollowIntent, FollowState, JUMP_BUTTON_SHOW_DELAY_MS, distance_from_scroll_bottom,
    follow_ignores_wheel, follow_needs_snap, follow_reducer, is_away_scroll_key, is_user_scroll_key,
    should_offer_jump_to_bottom,
};

/// A smooth jump that never reports `scrollend` settles after this long.
pub const JUMP_SETTLE_FALLBACK_MS: f64 = 1_000.0;
/// Upward movement without a wheel or key that adds up past this many points is a drag.
pub const DRIFT_INTENT_PX: f64 = 1.0;

/// The transcript scrollport's geometry, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrollport {
    pub scroll_height: f64,
    pub client_height: f64,
    pub scroll_top: f64,
}

impl Scrollport {
    /// The largest offset.
    pub fn max_top(&self) -> f64 {
        (self.scroll_height - self.client_height).max(0.0)
    }

    /// Distance from the bottom.
    pub fn distance(&self) -> f64 {
        distance_from_scroll_bottom(self.scroll_height, self.client_height, self.scroll_top)
    }

    fn snap(&mut self) {
        self.scroll_top = self.max_top();
    }
}

/// A wheel event over the transcript.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wheel {
    pub delta_y: f64,
    pub delta_x: f64,
    /// Pinch zoom arrives as a ctrl-wheel.
    pub ctrl: bool,
    /// Its time stamp (ms).
    pub at: f64,
    /// A nested scroller under the pointer (code block, table) can still scroll up.
    pub nested_can_scroll_up: bool,
}

impl Wheel {
    /// A plain vertical wheel tick at `at`.
    pub fn up(delta_y: f64, at: f64) -> Self {
        Self { delta_y, delta_x: 0.0, ctrl: false, at, nested_can_scroll_up: false }
    }
}

/// Where a key press landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyTarget {
    /// The transcript or a descendant that is not a control.
    Transcript,
    /// A button, link or other control inside the transcript (Space presses it).
    Control,
    /// A text field (the composer, a search box): keys type.
    TextEntry,
    /// A focused nested scroller that can still move in the key's direction.
    NestedScroller,
    /// The page body: only the pane pressed last scrolls.
    Body,
    /// Elsewhere in the window.
    Outside,
}

/// A key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key<'a> {
    pub key: &'a str,
    pub shift: bool,
    /// Alt, Ctrl or Meta held.
    pub modified: bool,
    pub target: KeyTarget,
}

impl<'a> Key<'a> {
    pub fn on(target: KeyTarget, key: &'a str) -> Self {
        Self { key, shift: false, modified: false, target }
    }
}

/// What a jump asks the scroller to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JumpMotion {
    /// It landed at once.
    Instant,
    /// Animate to this offset (the bottom when pressed).
    Smooth(f64),
}

/// The transcript's follow controller.
#[derive(Clone, Debug, Default)]
pub struct FollowController {
    state: FollowState,
    last_top: f64,
    drift: f64,
    offer_since: Option<f64>,
    jump_visible: bool,
    settle_deadline: Option<f64>,
    pressed_last: bool,
}

impl FollowController {
    /// A controller that follows from the start.
    pub fn new(port: &Scrollport) -> Self {
        Self { last_top: port.scroll_top, ..Self::default() }
    }

    /// The reducer state.
    pub fn state(&self) -> &FollowState {
        &self.state
    }

    /// `data-follow`.
    pub fn following(&self) -> bool {
        self.state.following
    }

    /// `overflow-anchor: none` while following: follow owns the bottom edge.
    pub fn owns_bottom_edge(&self) -> bool {
        self.state.following
    }

    /// Whether the Scroll to bottom button shows.
    pub fn jump_visible(&self) -> bool {
        self.jump_visible
    }

    /// This pane was the last one the reader pressed (Body keys scroll it).
    pub fn pressed_last(&self) -> bool {
        self.pressed_last
    }

    fn dispatch(&mut self, event: FollowEvent) {
        self.state = follow_reducer(self.state, event);
    }

    fn snap_if_following(&mut self, port: &mut Scrollport) {
        if self.state.following && !self.state.jump_pending && !self.state.scrollbar_held {
            port.snap();
            self.last_top = port.scroll_top;
        }
    }

    fn sync_offer(&mut self, streaming: bool, now: f64) {
        if should_offer_jump_to_bottom(&self.state, streaming) {
            let since = *self.offer_since.get_or_insert(now);
            self.jump_visible = now - since >= JUMP_BUTTON_SHOW_DELAY_MS;
        } else {
            self.offer_since = None;
            self.jump_visible = false;
        }
    }

    /// The layout pass after content or viewport size changed: a following view snaps before
    /// the next paint; a held scrollbar defers the snap to its release.
    pub fn content_changed(&mut self, port: &mut Scrollport, streaming: bool, now: f64) {
        self.snap_if_following(port);
        self.dispatch(FollowEvent::ContentResize { distance: port.distance(), scroll_top: Some(port.scroll_top) });
        self.sync_offer(streaming, now);
    }

    /// A wheel event. Returns `true` when the event must be swallowed (a coasting tick from a
    /// gesture that started before the last jump).
    pub fn wheel(&mut self, port: &Scrollport, wheel: Wheel) -> bool {
        if wheel.ctrl
            || wheel.delta_y >= 0.0
            || wheel.delta_y.abs() <= wheel.delta_x.abs()
            || wheel.nested_can_scroll_up
        {
            return false;
        }
        let swallow = follow_ignores_wheel(&self.state, wheel.at);
        self.dispatch(FollowEvent::UserIntent {
            intent: FollowIntent::WheelUp,
            at: wheel.at,
            can_scroll_up: port.scroll_top > 0.0,
        });
        swallow
    }

    /// A key press anywhere in the window.
    pub fn key(&mut self, port: &Scrollport, key: Key<'_>) {
        let reaches = match key.target {
            KeyTarget::Transcript | KeyTarget::Control => true,
            KeyTarget::Body => self.pressed_last,
            KeyTarget::TextEntry | KeyTarget::NestedScroller | KeyTarget::Outside => false,
        };
        if !reaches || key.modified || !is_user_scroll_key(key.key) {
            return;
        }
        if key.key == " " && key.target == KeyTarget::Control {
            return;
        }
        if is_away_scroll_key(key.key, key.shift) {
            self.dispatch(FollowEvent::UserIntent {
                intent: FollowIntent::Key,
                at: 0.0,
                can_scroll_up: port.scroll_top > 0.0,
            });
        }
    }

    /// A pointer press on the scrollport itself (its scrollbar).
    pub fn scrollbar_down(&mut self) {
        self.pressed_last = true;
        self.dispatch(FollowEvent::ScrollbarHold);
    }

    /// A pointer press inside this pane's content.
    pub fn content_down(&mut self) {
        self.pressed_last = true;
    }

    /// Another pane was pressed.
    pub fn other_pane_down(&mut self) {
        self.pressed_last = false;
    }

    /// The pointer went up anywhere.
    pub fn pointer_up(&mut self, port: &mut Scrollport) {
        if !self.state.scrollbar_held {
            return;
        }
        self.dispatch(FollowEvent::ScrollbarRelease { distance: port.distance() });
        self.snap_if_following(port);
    }

    /// The engine moved the viewport (a scroll event).
    pub fn scrolled(&mut self, port: &Scrollport) {
        let top = port.scroll_top;
        if top < self.last_top {
            let clamped = top >= port.max_top() && self.last_top > port.max_top();
            if clamped {
                self.dispatch(FollowEvent::ContentResize { distance: port.distance(), scroll_top: Some(top) });
                self.last_top = top;
                return;
            }
            self.drift += self.last_top - top;
            if self.drift > DRIFT_INTENT_PX {
                self.dispatch(FollowEvent::UserIntent { intent: FollowIntent::Drag, at: 0.0, can_scroll_up: true });
            }
        } else if top > self.last_top {
            self.drift = 0.0;
        }
        self.last_top = top;
        self.dispatch(FollowEvent::Settle { distance: port.distance(), scroll_top: Some(top), ended: false });
    }

    /// `scrollend`: a following view that rests short of the bottom snaps there.
    pub fn scroll_ended(&mut self, port: &mut Scrollport) {
        self.settle_deadline = None;
        self.dispatch(FollowEvent::Settle {
            distance: port.distance(),
            scroll_top: Some(port.scroll_top),
            ended: true,
        });
        if follow_needs_snap(&self.state) {
            port.snap();
            self.last_top = port.scroll_top;
            self.dispatch(FollowEvent::Settle {
                distance: port.distance(),
                scroll_top: Some(port.scroll_top),
                ended: true,
            });
        }
    }

    /// Scroll to bottom: smooth only when idle, with motion, and not already there.
    pub fn jump(&mut self, port: &mut Scrollport, streaming: bool, reduced_motion: bool, now: f64) -> JumpMotion {
        let smooth = !streaming && port.distance() > 1.0 && !reduced_motion;
        self.dispatch(FollowEvent::Jump { smooth });
        self.drift = 0.0;
        self.offer_since = None;
        self.jump_visible = false;
        if smooth {
            self.settle_deadline = Some(now + JUMP_SETTLE_FALLBACK_MS);
            return JumpMotion::Smooth(port.max_top());
        }
        port.snap();
        self.last_top = port.scroll_top;
        self.dispatch(FollowEvent::Settle {
            distance: port.distance(),
            scroll_top: Some(port.scroll_top),
            ended: true,
        });
        JumpMotion::Instant
    }

    /// Another conversation opened: follow again from its last line.
    pub fn reset(&mut self, port: &mut Scrollport) {
        self.dispatch(FollowEvent::Reset);
        self.drift = 0.0;
        self.offer_since = None;
        self.jump_visible = false;
        self.settle_deadline = None;
        port.snap();
        self.last_top = port.scroll_top;
    }

    /// Time passed: the jump button's show delay and the smooth-jump settle fallback.
    pub fn tick(&mut self, port: &mut Scrollport, streaming: bool, now: f64) {
        if self.settle_deadline.is_some_and(|d| now >= d) {
            self.scroll_ended(port);
        }
        self.sync_offer(streaming, now);
    }

    /// When [`Self::tick`] next has work, if ever.
    pub fn next_wake(&self) -> Option<f64> {
        let offer = (!self.jump_visible).then_some(self.offer_since).flatten().map(|s| s + JUMP_BUTTON_SHOW_DELAY_MS);
        match (offer, self.settle_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

/// Room the scrollport keeps clear under the overlaid chrome.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollPadding {
    pub top: f32,
    pub bottom: f32,
}

impl ScrollPadding {
    /// The toolbar's and footer's measured heights plus chrome floating above the composer.
    pub fn new(toolbar: f32, footer: f32, content_bottom_offset: f32) -> Self {
        Self { top: toolbar, bottom: footer + content_bottom_offset }
    }
}

/// The classic scrollbar's gutter: the footer and the jump button layer both end there, so the
/// button centres on the chat column the composer uses.
pub fn scrollbar_gutter(offset_width: f32, client_width: f32) -> f32 {
    (offset_width - client_width).max(0.0)
}
