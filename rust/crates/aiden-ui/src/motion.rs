//! `Motion`: the `--motion-*` tokens as Rune animations, folded with Reduce Motion (design.md 2.7).
//! Every duration is 0 under Reduce Motion, so every animation is instant.

use aiden_theme::generated::MOTION;
use aiden_theme::statics::Durations;
use rune::{Anim, Curve, Easing};

/// `--motion-easing`.
pub const STANDARD: Easing = bezier(MOTION.standard);
/// `--motion-large-easing`.
pub const EMPHASIZED: Easing = bezier(MOTION.emphasized);
/// `--motion-decelerate-easing`.
pub const DECELERATE: Easing = bezier(MOTION.decelerate);

/// CSS `ease-out`.
pub const EASE_OUT: Easing = Easing::cubic(0.0, 0.0, 0.58, 1.0);
/// `aiden-popover-out`'s duration.
pub const POPOVER_EXIT_MS: f32 = 100.0;
/// The split view's sidebar transition (`duration-300`).
pub const SIDEBAR_MS: f32 = 300.0;
/// `aiden-overlay-in`'s duration.
pub const OVERLAY_ENTER_MS: f32 = 160.0;

const fn bezier(p: [f32; 4]) -> Easing {
    Easing::cubic(p[0], p[1], p[2], p[3])
}

/// The motion tokens under one Reduce Motion state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub reduced: bool,
    pub durations: Durations,
}

impl Motion {
    pub fn new(reduced: bool) -> Self {
        Self { reduced, durations: Durations::new(reduced) }
    }

    fn tween(&self, ms: f32, easing: Easing) -> Anim {
        if ms <= 0.0 { Anim::INSTANT } else { Anim::new(Curve::tween(ms / 1000.0, easing)) }
    }

    /// `--motion-duration` (200 ms), standard easing.
    pub fn small(&self) -> Anim {
        self.tween(self.durations.small, STANDARD)
    }

    /// `--motion-fast-duration` (120 ms), standard easing.
    pub fn fast(&self) -> Anim {
        self.tween(self.durations.fast, STANDARD)
    }

    /// `--motion-exit-duration` (120 ms), standard easing.
    pub fn exit(&self) -> Anim {
        self.tween(self.durations.exit, STANDARD)
    }

    /// `--motion-large-duration` (360 ms), emphasized easing.
    pub fn large(&self) -> Anim {
        self.tween(self.durations.large, EMPHASIZED)
    }

    /// `aiden-dialog-out`/`aiden-overlay-out`: `--motion-exit-duration` (120 ms), decelerate.
    pub fn popup_exit(&self) -> Anim {
        self.tween(self.durations.exit, DECELERATE)
    }

    /// `aiden-popover-out`: 100 ms, decelerate (styles.css writes the literal).
    pub fn popover_exit(&self) -> Anim {
        self.tween(if self.reduced { self.durations.exit } else { POPOVER_EXIT_MS }, DECELERATE)
    }

    /// `aiden-overlay-in`: 160 ms `ease-out` (styles.css writes the literal).
    pub fn overlay_enter(&self) -> Anim {
        self.tween(if self.reduced { self.durations.small } else { OVERLAY_ENTER_MS }, EASE_OUT)
    }

    /// The split view's sidebar: `duration-300 ease-emphasized` (Tailwind's literal 300 ms),
    /// `motion-reduce:transition-none`.
    pub fn sidebar(&self) -> Anim {
        self.tween(if self.reduced { 0.0 } else { SIDEBAR_MS }, EMPHASIZED)
    }

    /// The popup entrance scale (`--motion-popup-scale`), 1 under Reduce Motion.
    pub fn popup_scale(&self) -> f32 {
        if self.reduced { 1.0 } else { MOTION.popup_scale }
    }

    /// The `:active` press distance in px (`--motion-press-distance`).
    pub fn press_distance(&self) -> f32 {
        MOTION.press_distance
    }
}
