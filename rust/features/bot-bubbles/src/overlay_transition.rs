//! Overlay display filtering and shrink/grow transition controller + Rune view.
//! Mirrors `renderer/bot-bubbles/overlay-app.tsx`.

use aiden_theme::generated::{MOTION, RADII};
use aiden_ui::activity_mark::Ease;
use aiden_ui::{Motion, Pal, ShapeExt};
use rune::{El, el};

use crate::head_layout::{HEAD_SIZE, HeadPosition};
use crate::shared::{BotBubble, BotBubbleOverlayInfo, BotBubbleRect, BotBubbleTransitionKind};

/// A shrink waits this long for its head before it fades out where it is.
pub const SHRINK_HEAD_WAIT_MS: u64 = 600;
/// Shrink/grow animation duration in ms (normal motion).
pub const TRANSITION_DURATION_MS: f32 = 340.0;
/// Reduced-motion / head-missing fade duration in ms.
pub const TRANSITION_FADE_MS: f32 = 150.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OverlayInfoState {
    Loading,
    Ready(BotBubbleOverlayInfo),
    Failed,
}

/// The heads that belong on this overlay's display; a `None` display is the primary one.
pub fn bubbles_for_overlay(bubbles: &[BotBubble], info: &OverlayInfoState) -> Vec<BotBubble> {
    match info {
        OverlayInfoState::Failed => bubbles.to_vec(),
        OverlayInfoState::Loading => Vec::new(),
        OverlayInfoState::Ready(overlay) => {
            let primary = overlay.primary.unwrap_or(true);
            bubbles
                .iter()
                .filter(|bubble| match bubble.placement.display_id {
                    None => primary,
                    Some(id) => id == overlay.display_id,
                })
                .cloned()
                .collect()
        }
    }
}

/// A transition with the head it flies to or from, as known when it arrived.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayTransition {
    pub bot_id: String,
    pub kind: BotBubbleTransitionKind,
    pub rect: BotBubbleRect,
    pub image: Option<String>,
    pub cover: Option<u64>,
    pub key: u64,
    pub head: Option<HeadPosition>,
}

/// One keyframe of a shrink or grow transition animation.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionKeyframe {
    pub opacity: f32,
    pub transform: Option<String>,
    pub border_radius: Option<String>,
}

/// A started transition animation (either full fly-to-head or fade-in-place).
#[derive(Clone, Debug, PartialEq)]
pub struct PlayedTransitionAnimation {
    pub keyframes: Vec<TransitionKeyframe>,
    pub duration_ms: f32,
    pub easing_token: &'static str,
    pub finished: bool,
}

/// One instant of the sheet's flight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionPose {
    pub opacity: f64,
    pub dx: f64,
    pub dy: f64,
    /// About the sheet's centre.
    pub scale: f64,
    /// Before scaling.
    pub radius: f64,
}

impl TransitionPose {
    fn towards(self, to: Self, t: f64) -> Self {
        let at = |a: f64, b: f64| a + (b - a) * t;
        Self {
            opacity: at(self.opacity, to.opacity),
            dx: at(self.dx, to.dx),
            dy: at(self.dy, to.dy),
            scale: at(self.scale, to.scale),
            radius: at(self.radius, to.radius),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionEvent {
    Shown,
    Done,
}

/// Lifecycle state machine for `BotBubbleTransitionView`.
///
/// Mirrors `BotBubbleTransitionView` in `renderer/bot-bubbles/overlay-app.tsx`:
/// - A shrink decodes its picture before showing it, emits `Shown`, waits up to
///   `SHRINK_HEAD_WAIT_MS` for its head, then animates into the head (or fades
///   in place if Reduce Motion is on or no head arrived).
/// - A grow with no head or with Reduce Motion is skipped and emits `Done` immediately.
/// - Re-renders (e.g. when other heads restack) never restart an already-started animation.
#[derive(Clone, Debug)]
pub struct OverlayTransitionState {
    pub transition: OverlayTransition,
    pub head: Option<HeadPosition>,
    pub reduce_motion: bool,
    pub pictured: bool,
    pub waited_out: bool,
    elapsed_since_pictured_ms: u64,
    shown_emitted: bool,
    done_emitted: bool,
    pub animation: Option<PlayedTransitionAnimation>,
    /// The head it flies to or from, as it stood when it set off.
    flight: Option<HeadPosition>,
    /// How far into `animation` the sheet is.
    elapsed_animating_ms: f32,
    pub started_count: usize,
    events: Vec<TransitionEvent>,
}

impl OverlayTransitionState {
    pub fn new(transition: OverlayTransition, head: Option<HeadPosition>, reduce_motion: bool) -> Self {
        let pictured = transition.image.is_none();
        let mut state = Self {
            transition,
            head,
            reduce_motion,
            pictured,
            waited_out: false,
            elapsed_since_pictured_ms: 0,
            shown_emitted: false,
            done_emitted: false,
            animation: None,
            flight: None,
            elapsed_animating_ms: 0.0,
            started_count: 0,
            events: Vec::new(),
        };
        if state.is_skipped() {
            state.emit_done();
        } else if state.pictured {
            state.on_pictured();
        }
        state
    }

    /// A grow with nowhere to start, or with Reduce Motion, is skipped so no window-sized sheet flashes.
    pub fn is_skipped(&self) -> bool {
        self.transition.kind == BotBubbleTransitionKind::Grow && (self.head.is_none() || self.reduce_motion)
    }

    /// Whether the picture layer is currently visible (decoded and not skipped).
    pub fn is_visible(&self) -> bool {
        !self.is_skipped() && self.pictured
    }

    /// Whether the rendered element should include the captured chat image.
    pub fn has_image(&self) -> bool {
        !self.is_skipped() && self.transition.image.is_some()
    }

    /// Called once the captured PNG image has been decoded (mirrors `img.decode()`).
    pub fn mark_decoded(&mut self) {
        if self.is_skipped() || self.pictured {
            return;
        }
        self.pictured = true;
        self.on_pictured();
    }

    fn on_pictured(&mut self) {
        if self.transition.kind == BotBubbleTransitionKind::Shrink && !self.shown_emitted {
            self.shown_emitted = true;
            self.events.push(TransitionEvent::Shown);
        }
        self.maybe_start_animation();
    }

    /// Update the target head position (e.g. when the head arrives or restacks).
    /// Never restarts an animation that has already begun.
    pub fn set_head(&mut self, head: Option<HeadPosition>) {
        self.head = head;
        self.maybe_start_animation();
    }

    /// Advance by one frame: the wait for a shrink's head (`SHRINK_HEAD_WAIT_MS`), then the
    /// animation itself, which ends (and says `Done`) when its time is up.
    pub fn tick(&mut self, dt_ms: u64) {
        if self.is_skipped() || !self.pictured {
            return;
        }
        if let Some(animation) = &self.animation {
            self.elapsed_animating_ms += dt_ms as f32;
            if self.elapsed_animating_ms >= animation.duration_ms {
                self.finish_animation();
            }
            return;
        }
        if self.transition.kind == BotBubbleTransitionKind::Shrink && !self.waited_out {
            self.elapsed_since_pictured_ms = self.elapsed_since_pictured_ms.saturating_add(dt_ms);
            if self.elapsed_since_pictured_ms >= SHRINK_HEAD_WAIT_MS {
                self.waited_out = true;
                self.maybe_start_animation();
            }
        }
    }

    fn maybe_start_animation(&mut self) {
        if self.is_skipped() || self.animation.is_some() || !self.pictured {
            return;
        }
        if self.transition.kind == BotBubbleTransitionKind::Shrink && self.head.is_none() && !self.waited_out {
            return;
        }
        let played = match (self.reduce_motion, self.head) {
            (true, _) | (_, None) => PlayedTransitionAnimation {
                keyframes: vec![
                    TransitionKeyframe { opacity: 1.0, transform: None, border_radius: None },
                    TransitionKeyframe { opacity: 0.0, transform: None, border_radius: None },
                ],
                duration_ms: TRANSITION_FADE_MS,
                easing_token: "--motion-easing",
                finished: false,
            },
            (false, Some(to)) => {
                let rect = self.transition.rect;
                let scale = HEAD_SIZE / rect.width.max(1.0);
                let dx = to.x + HEAD_SIZE / 2.0 - (rect.x + rect.width / 2.0);
                let dy = to.y + HEAD_SIZE / 2.0 - (rect.y + rect.height / 2.0);
                let small_transform = format!("translate({dx}px, {dy}px) scale({scale})");
                let small_radius = format!("{}px", rect.width / 2.0);
                let small = TransitionKeyframe {
                    opacity: 0.0,
                    transform: Some(small_transform.clone()),
                    border_radius: Some(small_radius.clone()),
                };
                let big = TransitionKeyframe {
                    opacity: 1.0,
                    transform: Some("translate(0, 0) scale(1)".to_owned()),
                    border_radius: Some(String::new()),
                };
                let keyframes = match self.transition.kind {
                    BotBubbleTransitionKind::Shrink => vec![big, small],
                    BotBubbleTransitionKind::Grow => vec![
                        TransitionKeyframe {
                            opacity: 1.0,
                            transform: Some(small_transform),
                            border_radius: Some(small_radius),
                        },
                        TransitionKeyframe {
                            opacity: 0.9,
                            transform: Some("translate(0, 0) scale(1)".to_owned()),
                            border_radius: Some(String::new()),
                        },
                        TransitionKeyframe {
                            opacity: 0.0,
                            transform: Some("translate(0, 0) scale(1)".to_owned()),
                            border_radius: Some(String::new()),
                        },
                    ],
                };
                PlayedTransitionAnimation {
                    keyframes,
                    duration_ms: TRANSITION_DURATION_MS,
                    easing_token: "--motion-large-easing",
                    finished: false,
                }
            }
        };
        self.flight = if self.reduce_motion { None } else { self.head };
        self.animation = Some(played);
        self.started_count += 1;
    }

    /// Where the sheet is drawn now: its keyframes at the eased share of its time.
    pub fn pose(&self) -> TransitionPose {
        let rect = self.transition.rect;
        let card = TransitionPose { opacity: 1.0, dx: 0.0, dy: 0.0, scale: 1.0, radius: f64::from(RADII.card) };
        let Some(animation) = &self.animation else {
            return TransitionPose { opacity: if self.pictured { 1.0 } else { 0.0 }, ..card };
        };
        if animation.finished {
            return TransitionPose { opacity: 0.0, ..card };
        }
        let linear = f64::from((self.elapsed_animating_ms / animation.duration_ms).clamp(0.0, 1.0));
        let curve = if self.flight.is_some() { MOTION.emphasized } else { MOTION.standard };
        let t = Ease(curve[0].into(), curve[1].into(), curve[2].into(), curve[3].into()).at(linear);
        let head = match self.flight {
            Some(head) => TransitionPose {
                opacity: 0.0,
                dx: head.x + HEAD_SIZE / 2.0 - (rect.x + rect.width / 2.0),
                dy: head.y + HEAD_SIZE / 2.0 - (rect.y + rect.height / 2.0),
                scale: HEAD_SIZE / rect.width.max(1.0),
                radius: rect.width / 2.0,
            },
            None => return TransitionPose { opacity: 1.0 - t, ..card },
        };
        match self.transition.kind {
            BotBubbleTransitionKind::Shrink => card.towards(head, t),
            BotBubbleTransitionKind::Grow if t < 0.5 => {
                TransitionPose { opacity: 1.0, ..head }.towards(TransitionPose { opacity: 0.9, ..card }, t * 2.0)
            }
            BotBubbleTransitionKind::Grow => TransitionPose { opacity: 0.9 * (2.0 - t * 2.0), ..card },
        }
    }

    /// Complete the running animation and emit `Done`.
    pub fn finish_animation(&mut self) {
        if let Some(anim) = &mut self.animation {
            if anim.finished {
                return;
            }
            anim.finished = true;
            self.emit_done();
        }
    }

    /// Cancel on unmount: clears the running animation without emitting `Done`.
    pub fn cancel_on_unmount(&mut self) {
        self.animation = None;
    }

    fn emit_done(&mut self) {
        if !self.done_emitted {
            self.done_emitted = true;
            self.events.push(TransitionEvent::Done);
        }
    }

    /// Drain pending lifecycle events (`Shown`, `Done`).
    pub fn take_events(&mut self) -> Vec<TransitionEvent> {
        std::mem::take(&mut self.events)
    }
}

/// [`bot_bubble_transition_view_with`] without the captured picture.
pub fn bot_bubble_transition_view(state: &OverlayTransitionState, pal: &Pal, motion: &Motion) -> Option<El> {
    bot_bubble_transition_view_with(state, None, pal, motion)
}

/// The sheet that flies between the Aiden window's chat and its head, drawn at
/// [`OverlayTransitionState::pose`]: the host ticks the state once a frame while it plays.
/// `picture` is the decoded capture of the chat. `None` when the transition is skipped.
pub fn bot_bubble_transition_view_with(
    state: &OverlayTransitionState,
    picture: Option<El>,
    pal: &Pal,
    _motion: &Motion,
) -> Option<El> {
    if state.is_skipped() {
        return None;
    }
    let rect = state.transition.rect;
    let kind_label = match state.transition.kind {
        BotBubbleTransitionKind::Shrink => "shrink",
        BotBubbleTransitionKind::Grow => "grow",
    };
    let pose = state.pose();
    let radius = pose.radius as f32;
    let mut sheet = el()
        .key(format!("bot-bubble-transition-{}-{}", kind_label, state.transition.key))
        .a11y_hidden()
        .absolute(rect.x as f32, rect.y as f32)
        .w(rect.width as f32)
        .h(rect.height as f32)
        .fill(pal.popover)
        .squircle(radius)
        .clip_rounded(radius)
        .opacity(pose.opacity as f32)
        .offset(pose.dx as f32, pose.dy as f32)
        .scale(pose.scale as f32)
        // The pose is the animation; nothing may ease towards it a second time.
        .instant_changes();
    for s in pal.elevation.popover {
        sheet = sheet.box_shadow(aiden_ui::pal::to_shadow(s));
    }
    if state.transition.image.is_some() {
        let image = el().key(format!("bot-bubble-transition-img-{}", state.transition.key)).w_full().h_full();
        sheet = sheet.child(match picture {
            Some(picture) => image.child(picture),
            None => image,
        });
    }
    Some(sheet)
}
