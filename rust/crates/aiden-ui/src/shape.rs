//! Corner shapes (design.md 2.5): every button-like control is a 16 px squircle unless it is a
//! selection control or opts out with `circle`, `flush` or `no-squircle`.

use aiden_theme::generated::RADII;
use rune::El;

/// CSS `corner-shape: squircle` draws a superellipse inside `border-radius`; Rune's continuous
/// corners ease over about 1.53× their radius instead, so the same silhouette takes a smaller
/// one. Fitted on the 2x reference masks of the 16 px button: a 9 pt continuous corner matches
/// the CSS corner's per-row coverage to within 1.4 px (the full 16 pt drew a capsule).
pub const SQUIRCLE_FIT: f32 = 9.0 / 16.0;

/// Tailwind's own `--radius-md` (0.375rem): the theme does not override it, so `rounded-md`
/// (Kbd, Checkbox) is 6 px.
pub const TAILWIND_RADIUS_MD: f32 = 6.0;

/// The Rune continuous-corner radius that draws a CSS squircle of radius `r`.
pub const fn squircle_radius(r: f32) -> f32 {
    r * SQUIRCLE_FIT
}

/// Shape builders on `El`.
pub trait ShapeExt: Sized {
    /// The CSS squircle of radius `r` (`border-radius: r; corner-shape: squircle`).
    fn squircle(self, r: f32) -> Self;
    /// No rounding (`flush`).
    fn flush(self) -> Self;
    /// Fully round (`circle`, pill radius).
    fn circle(self) -> Self;
    /// The button squircle (`--radius-button`).
    fn button_shape(self) -> Self {
        self.squircle(RADII.button)
    }
}

impl ShapeExt for El {
    fn squircle(self, r: f32) -> Self {
        self.radius(squircle_radius(r)).continuous_corners()
    }

    fn flush(self) -> Self {
        self.radius(0.0)
    }

    fn circle(self) -> Self {
        self.radius(RADII.pill)
    }
}
