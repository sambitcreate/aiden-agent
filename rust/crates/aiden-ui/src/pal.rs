//! `Pal`: every colour token of the applied appearance as a `rune::Color` (design.md 2.1–2.3, 3.3).
//!
//! Values come from [`aiden_theme::statics::Cascade`], which reproduces `<html>`'s custom-property
//! cascade (the 69 resolved tokens written inline, then the static `:root` block). CSS colour
//! mixes are already computed on 8-bit sRGB by `aiden-theme`; this module only converts to Rune's
//! linear colour with `rune::hex` + `.alpha`, never `Color::mix`.

use aiden_theme::statics::{Cascade, elevations};
use aiden_theme::tokens::{Elevations, ShadowSpec};
use aiden_theme::{AppliedAppearance, Rgba, Scheme};
use rune::{Color, Shadow};

/// A fully transparent colour (what an unknown token resolves to).
pub const CLEAR: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

/// An 8-bit sRGB colour as Rune's linear colour.
pub fn to_color(c: Rgba) -> Color {
    rune_core::color::hex(&format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)).map_or(CLEAR, |k| k.alpha(c.a))
}

/// One CSS box-shadow layer as a Rune shadow.
pub fn to_shadow(s: &ShadowSpec) -> Shadow {
    Shadow { x: s.x, y: s.y, blur: s.blur, spread: s.spread, color: to_color(s.color), inset: s.inset }
}

/// A filled action's four states.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fill {
    pub rest: Color,
    pub foreground: Color,
    pub hover: Color,
    pub active: Color,
}

/// A status ink and its surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatusInk {
    pub ink: Color,
    pub surface: Color,
}

/// A support colour and the text drawn on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Support {
    pub fill: Color,
    pub foreground: Color,
}

/// The semantic status tones, in `Status` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Red,
    Green,
    Warning,
}

/// Every colour token of one applied appearance.
#[derive(Clone, Copy, Debug)]
pub struct Pal {
    pub dark: bool,
    pub text: Color,
    pub toolbar_icon: Color,
    pub text2: Color,
    pub text3: Color,
    pub text4: Color,
    pub background: Color,
    pub sidebar: Color,
    pub popover: Color,
    pub context_bar: Color,
    pub control: Color,
    pub control_hover: Color,
    pub control_active: Color,
    pub input: Color,
    pub well: Color,
    pub list_hover: Color,
    pub list_selection: Color,
    pub scrim: Color,
    pub border_field: Color,
    pub separator: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub accent_foreground: Color,
    pub match_text: Color,
    pub fill_accent: Fill,
    pub fill_danger: Fill,
    /// Accent, red, green, warning.
    pub status: [StatusInk; 4],
    /// Red, green, warning.
    pub support: [Support; 3],
    pub focus_ring: Color,
    /// `--glass-fill` (sidebar and glass buttons).
    pub glass: Color,
    /// The opaque window base (`#f6f7f9` light, `#181b21` dark) under translucent surfaces.
    pub window_base: Color,
    pub elevation: &'static Elevations,
}

impl Pal {
    /// The palette of an applied appearance.
    pub fn new(applied: &AppliedAppearance) -> Self {
        Self::from_cascade(Cascade::applied(applied.scheme, &applied.tokens))
    }

    /// The palette before any appearance is applied (static fallbacks).
    pub fn fallback(scheme: Scheme) -> Self {
        Self::from_cascade(Cascade::fallback(scheme))
    }

    /// The palette of a cascade.
    pub fn from_cascade(c: Cascade<'_>) -> Self {
        let k = |name: &str| c.color(name).map_or(CLEAR, to_color);
        let fill = |base: &str| Fill {
            rest: k(&format!("--fill-{base}")),
            foreground: k(&format!("--fill-{base}-foreground")),
            hover: k(&format!("--fill-{base}-hover")),
            active: k(&format!("--fill-{base}-active")),
        };
        let status = |tone: &str| StatusInk {
            ink: k(&format!("--status-{tone}")),
            surface: k(&format!("--status-{tone}-surface")),
        };
        let support = |tone: &str| Support {
            fill: k(&format!("--support-{tone}")),
            foreground: k(&format!("--support-{tone}-foreground")),
        };
        let scheme = c.scheme();
        let base = match scheme {
            Scheme::Light => aiden_theme::generated::WINDOW_BASE_LIGHT,
            Scheme::Dark => aiden_theme::generated::WINDOW_BASE_DARK,
        };
        Self {
            dark: scheme == Scheme::Dark,
            text: k("--text-primary"),
            toolbar_icon: k("--toolbar-icon"),
            text2: k("--text-secondary"),
            text3: k("--text-tertiary"),
            text4: k("--text-quaternary"),
            background: k("--surface-background"),
            sidebar: k("--surface-sidebar"),
            popover: k("--surface-popover"),
            context_bar: k("--surface-context-bar"),
            control: k("--surface-control"),
            control_hover: k("--surface-control-hover"),
            control_active: k("--surface-control-active"),
            input: k("--surface-input"),
            well: k("--surface-well"),
            list_hover: k("--surface-list-hover"),
            list_selection: k("--surface-list-selection"),
            scrim: k("--surface-scrim"),
            border_field: k("--border-field"),
            separator: k("--border-separator"),
            accent: k("--accent"),
            accent_text: k("--accent-text"),
            accent_foreground: k("--accent-foreground"),
            match_text: k("--text-match"),
            fill_accent: fill("accent"),
            fill_danger: fill("danger"),
            status: [status("accent"), status("red"), status("green"), status("warning")],
            support: [support("red"), support("green"), support("warning")],
            focus_ring: k("--focus-ring"),
            glass: k("--glass-fill"),
            window_base: rune_core::color::hex(base).unwrap_or(CLEAR),
            elevation: elevations(scheme),
        }
    }

    /// A status tone's ink and surface.
    pub fn status(&self, tone: Tone) -> StatusInk {
        self.status[tone as usize]
    }

    /// An elevation as Rune shadows.
    pub fn shadows(layers: &[ShadowSpec]) -> Vec<Shadow> {
        layers.iter().map(to_shadow).collect()
    }
}
