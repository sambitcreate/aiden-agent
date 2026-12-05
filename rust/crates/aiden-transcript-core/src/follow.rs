//! `renderer/lib/scroll-follow.ts`: stick-to-bottom as an intent latch, and the jump button.

/// Distance remaining before the viewport's trailing edge.
pub fn distance_from_scroll_bottom(scroll_height: f64, client_height: f64, scroll_top: f64) -> f64 {
    scroll_height - client_height - scroll_top
}

/// Idle follow latch slop, so streaming layout jitter stays latched.
pub const SCROLL_FOLLOW_BOTTOM_THRESHOLD_PX: f64 = 24.0;
/// Follow re-arms when the reader returns within this distance of the bottom.
pub const FOLLOW_REARM_DISTANCE_PX: f64 = 40.0;
/// The jump button appears only beyond this distance while idle…
pub const JUMP_BUTTON_IDLE_DISTANCE_PX: f64 = 80.0;
/// …and beyond this one while a reply streams.
pub const JUMP_BUTTON_STREAMING_DISTANCE_PX: f64 = 160.0;
/// The jump button appears after this long away from the bottom and hides immediately.
pub const JUMP_BUTTON_SHOW_DELAY_MS: f64 = 150.0;
/// Wheel events closer together than this belong to one gesture.
pub const WHEEL_GESTURE_QUIET_MS: f64 = 160.0;

/// `isAtScrollBottom(distance, threshold = 24)`.
pub fn is_at_scroll_bottom(distance_from_bottom: f64, threshold_px: Option<f64>) -> bool {
    distance_from_bottom < threshold_px.unwrap_or(SCROLL_FOLLOW_BOTTOM_THRESHOLD_PX)
}

/// `shouldFollowScrollBottom`.
pub fn should_follow_scroll_bottom(auto_scroll_enabled: bool, at_bottom: bool) -> bool {
    auto_scroll_enabled && at_bottom
}

/// `shouldPinAfterContentGrowth`: pin from the pre-update latch.
pub fn should_pin_after_content_growth(was_following_latest: bool) -> bool {
    was_following_latest
}

/// A scrollable list's offsets (`pinOverflowListToEnd`'s element).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverflowList {
    /// Content height.
    pub scroll_height: f64,
    /// Scroll offset.
    pub scroll_top: f64,
}

/// `pinOverflowListToEnd`: pin an overflow list so its latest rows are in view.
pub fn pin_overflow_list_to_end(element: Option<&mut OverflowList>) {
    if let Some(element) = element {
        element.scroll_top = element.scroll_height;
    }
}

/// `isUserScrollKey`: keys that scroll a focused viewport (`KeyboardEvent.key` names).
pub fn is_user_scroll_key(key: &str) -> bool {
    matches!(key, "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown" | "Home" | "End" | " ")
}

/// `isAwayScrollKey`: keys that move the viewport toward the start (Shift+Space pages up).
pub fn is_away_scroll_key(key: &str, shift_key: bool) -> bool {
    matches!(key, "ArrowUp" | "PageUp" | "Home") || (key == " " && shift_key)
}

/// `FollowIntent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FollowIntent {
    /// An upward wheel event.
    WheelUp,
    /// A touch or selection drag.
    Drag,
    /// A scrolling key.
    Key,
}

/// `FollowState`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FollowState {
    /// The latch: keep the viewport pinned to the bottom as content grows.
    pub following: bool,
    /// A smooth jump to the bottom is still animating.
    pub jump_pending: bool,
    /// An upward wheel gesture that started before the last jump is still coasting.
    pub ignoring_momentum: bool,
    /// When the last wheel event arrived.
    pub last_wheel_at: Option<f64>,
    /// The last measured distance from the bottom.
    pub distance: f64,
    /// The reader is holding the scrollbar.
    pub scrollbar_held: bool,
    /// The scroll offset follow last pinned the viewport at.
    pub pinned_top: Option<f64>,
}

/// `INITIAL_FOLLOW_STATE`.
pub const INITIAL_FOLLOW_STATE: FollowState = FollowState {
    following: true,
    jump_pending: false,
    ignoring_momentum: false,
    last_wheel_at: None,
    distance: 0.0,
    scrollbar_held: false,
    pinned_top: None,
};

impl Default for FollowState {
    fn default() -> Self {
        INITIAL_FOLLOW_STATE
    }
}

/// `FollowEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FollowEvent {
    /// A user action that can move the viewport toward the start.
    UserIntent {
        /// Which action.
        intent: FollowIntent,
        /// When it happened (ms).
        at: f64,
        /// Whether it can actually move the viewport up.
        can_scroll_up: bool,
    },
    /// A scroll position sample; `ended` marks `scrollend`.
    Settle {
        /// Distance from the bottom.
        distance: f64,
        /// Scroll offset.
        scroll_top: Option<f64>,
        /// The scroll ended.
        ended: bool,
    },
    /// Content or viewport size changed; `distance` is measured after any snap.
    ContentResize {
        /// Distance from the bottom.
        distance: f64,
        /// Scroll offset.
        scroll_top: Option<f64>,
    },
    /// The reader pressed the scrollbar.
    ScrollbarHold,
    /// The reader let go of the scrollbar.
    ScrollbarRelease {
        /// Where it settled.
        distance: f64,
    },
    /// Jump to the bottom.
    Jump {
        /// Smooth jumps keep a pending latch until they land.
        smooth: bool,
    },
    /// A different conversation opened.
    Reset,
}

fn with_pinned_top(state: FollowState, scroll_top: Option<f64>) -> FollowState {
    if !state.following {
        return FollowState { pinned_top: None, ..state };
    }
    match scroll_top {
        Some(top) if !state.jump_pending && state.distance <= FOLLOW_REARM_DISTANCE_PX => {
            FollowState { pinned_top: Some(top), ..state }
        }
        _ => state,
    }
}

fn is_coasting_wheel(state: &FollowState, at: f64) -> bool {
    state.ignoring_momentum && state.last_wheel_at.is_some_and(|last| at - last < WHEEL_GESTURE_QUIET_MS)
}

/// `followIgnoresWheel`: an upward wheel event from a gesture that was coasting at the jump.
pub fn follow_ignores_wheel(state: &FollowState, at: f64) -> bool {
    is_coasting_wheel(state, at)
}

/// `followReducer`: only a user gesture that can move the viewport up ends follow.
pub fn follow_reducer(state: FollowState, event: FollowEvent) -> FollowState {
    match event {
        FollowEvent::UserIntent { intent: FollowIntent::WheelUp, at, can_scroll_up } => {
            if is_coasting_wheel(&state, at) {
                return FollowState { last_wheel_at: Some(at), ..state };
            }
            let next = FollowState { ignoring_momentum: false, last_wheel_at: Some(at), ..state };
            if !can_scroll_up {
                return next;
            }
            FollowState { following: false, jump_pending: false, ..next }
        }
        FollowEvent::UserIntent { can_scroll_up, .. } => {
            let released = FollowState { ignoring_momentum: false, jump_pending: false, ..state };
            if can_scroll_up { FollowState { following: false, ..released } } else { released }
        }
        FollowEvent::Settle { distance, scroll_top, ended } => {
            let toward_end = distance < state.distance;
            let near_end = distance <= FOLLOW_REARM_DISTANCE_PX;
            let rearm = !state.following && !state.scrollbar_held && toward_end && near_end;
            let dragged_away = state.scrollbar_held && !near_end;
            let displaced = state.following
                && !state.jump_pending
                && !near_end
                && match (scroll_top, state.pinned_top) {
                    (Some(top), Some(pinned)) => top < pinned - FOLLOW_REARM_DISTANCE_PX,
                    _ => false,
                };
            with_pinned_top(
                FollowState {
                    distance,
                    following: (state.following || rearm) && !dragged_away && !displaced,
                    jump_pending: state.jump_pending && !ended,
                    ..state
                },
                scroll_top,
            )
        }
        FollowEvent::ContentResize { distance, scroll_top } => {
            with_pinned_top(FollowState { distance, ..state }, scroll_top)
        }
        FollowEvent::ScrollbarHold => {
            FollowState { scrollbar_held: true, ignoring_momentum: false, jump_pending: false, ..state }
        }
        FollowEvent::ScrollbarRelease { distance } => {
            let near_end = distance <= FOLLOW_REARM_DISTANCE_PX;
            with_pinned_top(
                FollowState { scrollbar_held: false, distance, following: state.following || near_end, ..state },
                None,
            )
        }
        FollowEvent::Jump { smooth } => FollowState {
            following: true,
            jump_pending: smooth,
            ignoring_momentum: true,
            scrollbar_held: false,
            pinned_top: None,
            ..state
        },
        FollowEvent::Reset => INITIAL_FOLLOW_STATE,
    }
}

/// `followNeedsSnap`: a following viewport needs another snap to reach the true bottom.
pub fn follow_needs_snap(state: &FollowState) -> bool {
    state.following && !state.jump_pending && state.distance > 0.5
}

/// `shouldOfferJumpToBottom`: distance only decides visibility.
pub fn should_offer_jump_to_bottom(state: &FollowState, streaming: bool) -> bool {
    if state.following || state.jump_pending {
        return false;
    }
    state.distance > if streaming { JUMP_BUTTON_STREAMING_DISTANCE_PX } else { JUMP_BUTTON_IDLE_DISTANCE_PX }
}
