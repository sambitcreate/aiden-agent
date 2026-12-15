//! Two-finger input for the flat simulator view. Port of `renderer/lib/device-multitouch.ts`.
//!
//! - Option-drag: two touches mirrored around the screen centre (pinch and rotate).
//! - Option+Shift-drag: the same pair, moved together for a two-finger pan.
//! - A trackpad pinch becomes a pinch around the pointer.
//!
//! Points are normalized 0..1 in the displayed screen, like single touches; the stream client
//! remaps them for a rotated device.

/// One normalized touch, `(x, y)`.
pub type TouchPoint = (f64, f64);
/// Two normalized touches.
pub type TouchPair = [TouchPoint; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultiTouchPhase {
    Begin,
    Move,
    End,
}

impl MultiTouchPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Move => "move",
            Self::End => "end",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultiTouchMode {
    Pinch,
    Pan,
}

/// Where a gesture sends its touches (`MultiTouchSink.sendMultiTouch`).
pub type MultiTouchSink<'a> = &'a mut dyn FnMut(MultiTouchPhase, TouchPair);

pub const SCREEN_CENTER: TouchPoint = (0.5, 0.5);

fn clamp_point(point: TouchPoint) -> TouchPoint {
    (point.0.clamp(0.0, 1.0), point.1.clamp(0.0, 1.0))
}

/// Option alone pinches or rotates; Option+Shift pans; anything else is a normal touch.
pub fn multi_touch_mode(alt: bool, shift: bool, meta: bool, ctrl: bool) -> Option<MultiTouchMode> {
    if !alt || meta || ctrl {
        return None;
    }
    Some(if shift { MultiTouchMode::Pan } else { MultiTouchMode::Pinch })
}

/// The pointer's touch and its mirror through the screen centre, both kept on the screen.
pub fn mirror_touch_pair(x: f64, y: f64) -> TouchPair {
    let first = clamp_point((x, y));
    [first, clamp_point((2.0 * SCREEN_CENTER.0 - first.0, 2.0 * SCREEN_CENTER.1 - first.1))]
}

/// Midpoint, separation, and angle (radians, screen axes) of a pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairGeometry {
    pub center: TouchPoint,
    pub distance: f64,
    pub angle: f64,
}

pub fn pair_geometry([first, second]: TouchPair) -> PairGeometry {
    let (dx, dy) = (second.0 - first.0, second.1 - first.1);
    PairGeometry {
        center: ((first.0 + second.0) / 2.0, (first.1 + second.1) / 2.0),
        distance: dx.hypot(dy),
        angle: dy.atan2(dx),
    }
}

/// Moves a pair by `delta`, limited so both touches stay on the screen and keep their spacing.
pub fn translate_pair([first, second]: TouchPair, delta: TouchPoint) -> TouchPair {
    let dx = delta.0.max(-first.0.min(second.0)).min(1.0 - first.0.max(second.0));
    let dy = delta.1.max(-first.1.min(second.1)).min(1.0 - first.1.max(second.1));
    [(first.0 + dx, first.1 + dy), (second.0 + dx, second.1 + dy)]
}

#[derive(Debug, Clone, Copy)]
struct ActiveGesture {
    mode: MultiTouchMode,
    start: TouchPoint,
    anchor: TouchPair,
    last: TouchPair,
}

/// One Option-drag (pinch/rotate) or Option+Shift-drag (pan), sent as begin, moves, and end.
#[derive(Debug, Default, Clone)]
pub struct MultiTouchGesture {
    state: Option<ActiveGesture>,
}

impl MultiTouchGesture {
    pub fn active(&self) -> bool {
        self.state.is_some()
    }

    pub fn begin(&mut self, point: TouchPoint, mode: MultiTouchMode, sink: MultiTouchSink<'_>) -> TouchPair {
        if let Some(previous) = self.state.take() {
            sink(MultiTouchPhase::End, previous.last);
        }
        let pair = mirror_touch_pair(point.0, point.1);
        self.state = Some(ActiveGesture { mode, start: clamp_point(point), anchor: pair, last: pair });
        sink(MultiTouchPhase::Begin, pair);
        pair
    }

    /// `None` when no gesture is active.
    pub fn move_to(&mut self, point: TouchPoint, sink: MultiTouchSink<'_>) -> Option<TouchPair> {
        let state = self.state.as_mut()?;
        let target = clamp_point(point);
        let pair = match state.mode {
            MultiTouchMode::Pan => translate_pair(state.anchor, (target.0 - state.start.0, target.1 - state.start.1)),
            MultiTouchMode::Pinch => mirror_touch_pair(target.0, target.1),
        };
        state.last = pair;
        sink(MultiTouchPhase::Move, pair);
        Some(pair)
    }

    /// Lifts both fingers where they last were.
    pub fn end(&mut self, sink: MultiTouchSink<'_>) {
        if let Some(state) = self.state.take() {
            sink(MultiTouchPhase::End, state.last);
        }
    }
}

/// The radius a trackpad pinch starts at, as a fraction of the screen.
pub const TRACKPAD_PINCH_START_RADIUS: f64 = 0.15;
const TRACKPAD_PINCH_MIN_RADIUS: f64 = 0.03;
const TRACKPAD_PINCH_MAX_RADIUS: f64 = 0.48;
/// Wheel deltas per e-fold of scale.
const TRACKPAD_PINCH_SENSITIVITY: f64 = 100.0;
pub const TRACKPAD_PINCH_IDLE_MS: i64 = 150;

#[derive(Debug, Clone, Copy)]
struct ActivePinch {
    center: TouchPoint,
    radius: f64,
    last: TouchPair,
    ends_at: i64,
}

/// Turns a run of trackpad pinch events into one two-finger pinch around the pointer. The pinch
/// ends at [`TrackpadPinch::deadline`], which every event pushes back; the caller owns the timer.
#[derive(Debug, Default, Clone)]
pub struct TrackpadPinch {
    state: Option<ActivePinch>,
}

impl TrackpadPinch {
    pub fn active(&self) -> bool {
        self.state.is_some()
    }

    /// When the pinch ends unless another event arrives first.
    pub fn deadline(&self) -> Option<i64> {
        self.state.map(|state| state.ends_at)
    }

    /// One pinch event. Returns the pair it moved to.
    pub fn wheel(&mut self, delta_y: f64, point: TouchPoint, now_ms: i64, sink: MultiTouchSink<'_>) -> TouchPair {
        let pair_at = |center: TouchPoint, radius: f64| [(center.0 - radius, center.1), (center.0 + radius, center.1)];
        let state = self.state.get_or_insert_with(|| {
            // The pinch centre sits where both fingers fit on the screen at the starting radius.
            let margin = TRACKPAD_PINCH_START_RADIUS;
            let center = (point.0.clamp(margin, 1.0 - margin), point.1.clamp(0.0, 1.0));
            let last = pair_at(center, margin);
            sink(MultiTouchPhase::Begin, last);
            ActivePinch { center, radius: margin, last, ends_at: 0 }
        });
        let limit = TRACKPAD_PINCH_MAX_RADIUS.min(state.center.0).min(1.0 - state.center.0);
        let scaled = state.radius * (-delta_y / TRACKPAD_PINCH_SENSITIVITY).exp();
        state.radius = scaled.max(TRACKPAD_PINCH_MIN_RADIUS).min(limit);
        state.last = pair_at(state.center, state.radius);
        state.ends_at = now_ms + TRACKPAD_PINCH_IDLE_MS;
        let pair = state.last;
        sink(MultiTouchPhase::Move, pair);
        pair
    }

    /// Ends the pinch once events stopped arriving. Returns whether it ended now.
    pub fn poll(&mut self, now_ms: i64, sink: MultiTouchSink<'_>) -> bool {
        if self.deadline().is_none_or(|at| now_ms < at) {
            return false;
        }
        self.cancel(sink);
        true
    }

    /// Ends an active pinch now, e.g. when the view goes away.
    pub fn cancel(&mut self, sink: MultiTouchSink<'_>) {
        if let Some(state) = self.state.take() {
            sink(MultiTouchPhase::End, state.last);
        }
    }
}
