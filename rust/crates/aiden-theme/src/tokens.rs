//! Types for the generated static tokens (`generated.rs`): presets, radii, text steps,
//! elevations, motion, z-order, Settings variables and Sonner's toast constants.

use crate::config::{PresetId, Scheme};

/// One scheme of a preset: `ThemePalette`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub canvas: &'static str,
    pub sidebar: &'static str,
    pub raised: &'static str,
    pub foreground: &'static str,
    pub secondary: &'static str,
    pub accent: &'static str,
    pub success: &'static str,
    pub warning: &'static str,
    pub danger: &'static str,
}

impl Palette {
    /// The nine slots in the protocol fixture's key order.
    pub fn slots(&self) -> [(&'static str, &'static str); 9] {
        [
            ("canvas", self.canvas),
            ("sidebar", self.sidebar),
            ("raised", self.raised),
            ("foreground", self.foreground),
            ("secondary", self.secondary),
            ("accent", self.accent),
            ("success", self.success),
            ("warning", self.warning),
            ("danger", self.danger),
        ]
    }
}

/// `ThemePreset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub id: PresetId,
    pub label: &'static str,
    pub light: Palette,
    pub dark: Palette,
}

impl Preset {
    /// `preset[scheme]`.
    pub fn palette(&self, scheme: Scheme) -> &Palette {
        match scheme {
            Scheme::Light => &self.light,
            Scheme::Dark => &self.dark,
        }
    }
}

/// An sRGB colour with straight alpha, as CSS writes it (`rgb(r g b / a)`, `#RRGGBB`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Rgba {
    /// A colour from 8-bit channels and alpha.
    pub const fn new(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Opaque.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// The same colour at alpha `a`.
    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }
}

/// One `box-shadow` layer: `[inset] x y blur spread color`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowSpec {
    pub x: f32,
    pub y: f32,
    /// The CSS blur radius.
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
    pub inset: bool,
}

/// The nine `--elevation-*` steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Elevations {
    pub control: &'static [ShadowSpec],
    pub control_hover: &'static [ShadowSpec],
    pub control_pressed: &'static [ShadowSpec],
    pub popover: &'static [ShadowSpec],
    pub toast: &'static [ShadowSpec],
    pub dialog: &'static [ShadowSpec],
    pub modal: &'static [ShadowSpec],
    pub onboarding: &'static [ShadowSpec],
    pub composer: &'static [ShadowSpec],
}

impl Elevations {
    /// Every step with its token name (`control-hover` for `--elevation-control-hover`).
    pub fn all(&self) -> [(&'static str, &'static [ShadowSpec]); 9] {
        [
            ("control", self.control),
            ("control-hover", self.control_hover),
            ("control-pressed", self.control_pressed),
            ("popover", self.popover),
            ("toast", self.toast),
            ("dialog", self.dialog),
            ("modal", self.modal),
            ("onboarding", self.onboarding),
            ("composer", self.composer),
        ]
    }
}

/// `--radius-*` in px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radii {
    pub xs: f32,
    pub sm: f32,
    pub control: f32,
    pub button: f32,
    pub menu: f32,
    pub card: f32,
    pub dialog: f32,
    pub popover: f32,
    pub sheet: f32,
    pub composer: f32,
    pub pill: f32,
}

/// A text step's size and line height as offsets from the UI font size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepOffset {
    pub size: f32,
    pub line_height: f32,
}

/// The eight `--text-*` steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeSteps {
    pub heading1: StepOffset,
    pub heading2: StepOffset,
    pub large_strong: StepOffset,
    pub regular: StepOffset,
    pub strong: StepOffset,
    pub small: StepOffset,
    pub small_strong: StepOffset,
    pub mini: StepOffset,
}

/// `--motion-*`: durations in ms, cubic-bezier control points, popup scale and press distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionTokens {
    pub small_ms: f32,
    pub fast_ms: f32,
    pub exit_ms: f32,
    pub large_ms: f32,
    /// Every duration under Reduce Motion.
    pub reduced_ms: f32,
    pub standard: [f32; 4],
    pub emphasized: [f32; 4],
    pub decelerate: [f32; 4],
    pub popup_scale: f32,
    pub press_distance: f32,
}

/// `--z-*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZOrder {
    pub sticky: i32,
    pub dropdown: i32,
    pub overlay: i32,
    pub modal: i32,
    pub popover: i32,
    pub toast: i32,
}

/// `.settings-responsive` variables.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsTokens {
    pub card_radius: f32,
    /// `color-mix(in srgb, var(--surface-popover) N%, transparent)`.
    pub card_fill_popover_percent: f32,
    pub row_inset: f32,
    pub row_gap: f32,
}

/// Sonner 2.0.7's toast constants plus Aiden's `Toaster` offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SonnerTokens {
    pub offset: f32,
    pub lifetime_ms: f32,
    pub visible: usize,
    pub width: f32,
    pub gap: f32,
    pub time_before_unmount_ms: f32,
    pub swipe_threshold: f32,
}

/// `SplitView` sidebar width limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarLimits {
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

/// `TooltipProvider` delays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TooltipDelays {
    pub delay_ms: f32,
    pub skip_delay_ms: f32,
}
