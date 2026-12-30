//! `Button` (`ui.tsx:88-136`): three sizes, eight variants, a 16 px squircle, `:active`
//! translateY(1px) and the optional `.96` press scale.

use aiden_theme::generated::{MOTION, RADII};
use rune::Icon;
use rune::{El, Shadow, el, icon, row, text};

use super::{DISABLED_OPACITY, Handler};
use crate::focus::FocusExt;
use crate::pal::Pal;
use crate::shape::ShapeExt;
use crate::typo::Type;

/// `variant`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variant {
    #[default]
    Filled,
    Muted,
    Transparent,
    Glass,
    Toolbar,
    Bar,
    Accent,
    /// `glassAccent`: drawn exactly like `accent` (`ui.tsx`).
    GlassAccent,
    Destructive,
}

/// `size`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

impl Size {
    /// `(min height / icon-only side, horizontal padding, gap, icon size)`.
    pub const fn metrics(self) -> (f32, f32, f32, f32) {
        match self {
            Size::Small => (28.0, 12.0, 6.0, 16.0),
            Size::Medium => (32.0, 16.0, 6.0, 18.0),
            Size::Large => (36.0, 20.0, 8.0, 20.0),
        }
    }
}

/// One variant's fills: rest, hover, active, focus-visible, ink, and whether it carries the
/// control elevation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VariantLook {
    pub rest: rune::Color,
    pub hover: rune::Color,
    pub active: rune::Color,
    pub focus: rune::Color,
    pub ink: rune::Color,
    pub elevated: bool,
}

/// The fills `ui.tsx:114-129` gives each variant.
pub fn look(p: &Pal, variant: Variant, pressed: bool) -> VariantLook {
    let clear = crate::pal::CLEAR;
    let half = |c: rune::Color| c.alpha(c.a * 0.5);
    let seventy = |c: rune::Color| c.alpha(c.a * 0.7);
    match variant {
        Variant::Filled => VariantLook {
            rest: p.control,
            hover: p.control_hover,
            active: p.control_active,
            focus: p.control_active,
            ink: p.text,
            elevated: true,
        },
        Variant::Muted => VariantLook {
            rest: half(p.control),
            hover: p.control,
            active: p.control_hover,
            focus: p.control,
            ink: p.text,
            elevated: false,
        },
        Variant::Transparent => VariantLook {
            rest: clear,
            hover: p.list_hover,
            active: p.list_selection,
            focus: p.list_selection,
            ink: p.text,
            elevated: false,
        },
        Variant::Glass | Variant::Toolbar => VariantLook {
            rest: opaque_over(p.glass, p.window_base),
            hover: opaque_over(seventy(p.control), p.window_base),
            active: p.control_active,
            focus: p.control_active,
            ink: if variant == Variant::Toolbar { p.toolbar_icon } else { p.text },
            elevated: true,
        },
        Variant::Bar => VariantLook {
            rest: if pressed { p.list_selection } else { clear },
            hover: p.list_hover,
            active: p.list_selection,
            focus: p.list_hover,
            ink: if pressed { p.text } else { p.toolbar_icon },
            elevated: false,
        },
        Variant::Accent | Variant::GlassAccent => VariantLook {
            rest: p.fill_accent.rest,
            hover: p.fill_accent.hover,
            active: p.fill_accent.active,
            focus: p.fill_accent.hover,
            ink: p.fill_accent.foreground,
            elevated: true,
        },
        Variant::Destructive => VariantLook {
            rest: p.fill_danger.rest,
            hover: p.fill_danger.hover,
            active: p.fill_danger.active,
            focus: p.fill_danger.hover,
            ink: p.fill_danger.foreground,
            elevated: true,
        },
    }
}

/// The control elevation as Rune shadows (skips blurred layers on settled software fallback).
pub fn control_shadows(p: &Pal) -> Vec<Shadow> {
    p.shadows_for(p.elevation.control)
}

/// A button.
pub struct Button<S> {
    key: String,
    label: String,
    /// An accessible name different from the visible label (`aria-label`).
    aria_label: Option<String>,
    /// Visible content in place of the plain label text.
    content: Option<El>,
    icon: Option<&'static Icon>,
    variant: Variant,
    size: Size,
    icon_only: bool,
    /// The icon follows the label (`<Button>Open<ChevronRight /></Button>`).
    trailing_icon: bool,
    press_feedback: bool,
    reduced: bool,
    disabled: bool,
    pressed: Option<bool>,
    expanded: Option<bool>,
    /// An ink override (React's `text-tertiary` on a bar/transparent trigger).
    tint: Option<rune::Color>,
    hover_tint: Option<rune::Color>,
    /// The horizontal padding when it differs from the size's own (`px-1.5`).
    padding: Option<f32>,
    /// The label-to-icon gap when it differs from the size's own (`gap-1`).
    gap: Option<f32>,
    /// The icon size when it differs from the size's own (`[&_svg]:size-3.5`).
    icon_px: Option<f32>,
    /// No elevation of its own (`shadow-none`).
    flat: bool,
    role: &'static str,
    on_press: Option<Handler<S>>,
}

impl<S: 'static> Button<S> {
    /// A medium filled button labelled `label`, keyed `key`.
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            aria_label: None,
            content: None,
            icon: None,
            variant: Variant::Filled,
            size: Size::Medium,
            icon_only: false,
            trailing_icon: false,
            press_feedback: false,
            reduced: false,
            disabled: false,
            pressed: None,
            expanded: None,
            tint: None,
            hover_tint: None,
            padding: None,
            gap: None,
            icon_px: None,
            flat: false,
            role: "button",
            on_press: None,
        }
    }

    /// The accessible name when it differs from the visible text (`aria-label`), as `Open`
    /// reads `Open workspace in Cursor`.
    pub fn aria_label(mut self, label: impl Into<String>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Visible content in place of the plain label text (a generated title revealing itself);
    /// `label` stays the accessible name.
    pub fn content(mut self, content: El) -> Self {
        self.content = Some(content);
        self
    }

    pub fn variant(mut self, v: Variant) -> Self {
        self.variant = v;
        self
    }

    pub fn size(mut self, s: Size) -> Self {
        self.size = s;
        self
    }

    pub fn icon(mut self, i: &'static Icon) -> Self {
        self.icon = Some(i);
        self
    }

    /// Square, label becomes the accessible name only.
    /// Draws `icon` after the label instead of before it (React children `Label <Icon />`).
    pub fn trailing_icon(mut self, i: &'static Icon) -> Self {
        self.icon = Some(i);
        self.trailing_icon = true;
        self
    }

    pub fn icon_only(mut self) -> Self {
        self.icon_only = true;
        self
    }

    /// Draws the icon at `px` instead of the size's own (`[&_svg]:size-3.5` is 14).
    pub fn icon_size(mut self, px: f32) -> Self {
        self.icon_px = Some(px);
        self
    }

    /// `shadow-none`: a button inside an [`action_group`], which carries the elevation.
    pub fn flat(mut self) -> Self {
        self.flat = true;
        self
    }

    /// The `.96` press scale (`button-press-feedback`); off under Reduce Motion.
    pub fn press_feedback(mut self, reduced: bool) -> Self {
        self.press_feedback = true;
        self.reduced = reduced;
        self
    }

    /// Aiden's folded Reduce Motion (`data-reduce-motion`): no 1 pt press sink and no press
    /// scale. The app's setting is not Rune's system flag, so every button takes it.
    pub fn reduced(mut self, reduced: bool) -> Self {
        self.reduced = reduced;
        self
    }

    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }

    /// `aria-pressed`.
    pub fn pressed(mut self, on: bool) -> Self {
        self.pressed = Some(on);
        self
    }

    /// `aria-expanded`.
    pub fn expanded(mut self, open: bool) -> Self {
        self.expanded = Some(open);
        self
    }

    /// Overrides the variant's ink (React's `text-tertiary` on a trigger).
    pub fn tint(mut self, ink: rune::Color) -> Self {
        self.tint = Some(ink);
        self
    }

    /// The ink while the pointer is over the button (`hover:text-primary` beside a `tint`).
    /// NOTE S-final3: additive, for dictation History's `text-secondary hover:text-primary` actions.
    pub fn hover_tint(mut self, ink: rune::Color) -> Self {
        self.hover_tint = Some(ink);
        self
    }

    /// Overrides the horizontal padding (`px-1.5` on the chat title trigger).
    pub fn padding(mut self, px: f32) -> Self {
        self.padding = Some(px);
        self
    }

    /// Overrides the label-to-icon gap (`gap-1`).
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = Some(gap);
        self
    }

    /// Renders as a link (`asChild` around `<a>`), keeping the button chrome.
    pub fn as_link(mut self) -> Self {
        self.role = "link";
        self
    }

    pub fn on_press(mut self, f: impl Fn(&mut S, &mut rune::Tx) + 'static) -> Self {
        self.on_press = Some(Box::new(f));
        self
    }

    /// Builds the element.
    pub fn build(self, p: &Pal, t: &Type) -> El {
        let (h, size_px, size_gap, size_icon) = self.size.metrics();
        let icon_size = self.icon_px.unwrap_or(size_icon);
        let (px, gap) = (self.padding.unwrap_or(size_px), self.gap.unwrap_or(size_gap));
        let on = self.pressed.unwrap_or(false) || self.expanded.unwrap_or(false);
        let mut look = look(p, self.variant, on);
        if let Some(ink) = self.tint {
            look.ink = ink;
        }
        let mut b = el()
            .key(self.key)
            .role(self.role)
            .label(self.aria_label.clone().unwrap_or_else(|| self.label.clone()))
            .focusable(!self.disabled)
            .items_center()
            .justify_center()
            .gap(gap)
            .min_h(h)
            .fill(look.rest)
            .hover_fill(look.hover)
            .press_fill(look.active)
            .focus_fill(look.focus)
            .color(look.ink)
            .button_shape()
            .focus_default(p);
        if self.icon_only {
            b = b.size(h, h);
        } else {
            b = b.px(px).py(2.0);
        }
        if look.elevated && !self.flat {
            for s in control_shadows(p) {
                b = b.box_shadow(s);
            }
        }
        // Persistent glass/toolbar buttons intentionally omit `.backdrop_blur()` (Owner Q1,
        // W1-3): `look()` composites `p.glass` over `p.window_base` via `opaque_over` so macOS
        // Metal keeps `CAMetalLayer.framebufferOnly = true` and AFBC compression.
        let hover_ink = self.hover_tint.or((self.variant == Variant::Bar).then_some(p.text));
        if hover_ink.is_some() {
            b = b.hover_group_pointer();
        }
        if !self.reduced {
            b = b.press_offset(0.0, MOTION.press_distance);
            if self.press_feedback {
                b = b.press_scale(MOTION.popup_scale);
            }
        }
        if let Some(on) = self.pressed {
            b = b.checked(on);
        }
        if let Some(open) = self.expanded {
            b = b.expanded(open);
        }
        let ink = |e: El| match hover_ink {
            // `bar`: `hover:text-primary`.
            Some(c) => e.group_color(c),
            None => e,
        };
        let leading = self.icon.filter(|_| !self.trailing_icon || self.icon_only);
        if let Some(i) = leading {
            b = b.child(ink(icon(i, icon_size).color(look.ink)));
        }
        if !self.icon_only {
            b = if let Some(content) = self.content {
                b.child(content)
            } else {
                // A 21 pt line starts on a half point in a 28, 32 or 36 pt button. Chromium paints
                // its baseline on the next whole point and Rune on the last one, so the label
                // leans down by one.
                b.child(ink(text(self.label).font(t.button).color(look.ink).nowrap().pt(1.0)))
            };
            if let Some(i) = self.icon.filter(|_| self.trailing_icon) {
                b = b.child(ink(icon(i, icon_size).color(look.ink)));
            }
        }
        if self.disabled {
            b = b.opacity(DISABLED_OPACITY).disabled(true);
        } else if let Some(f) = self.on_press {
            // A `<button>` presses on Return as well as Space.
            b = b.on_press(move |s: &mut S, tx: &mut rune::Tx| f(s, tx)).press_on_return();
        }
        b
    }

    /// The press scale this button applies while active (1.0 when static or under reduced motion,
    /// `MOTION.popup_scale` (0.96) when `press_feedback` is enabled and motion is allowed).
    pub fn effective_press_scale(&self) -> f32 {
        if !self.reduced && self.press_feedback { MOTION.popup_scale } else { 1.0 }
    }
}

/// `squircle-action-group squircle-control shadow-control`: a send or allow button joined to its
/// menu button. The group has the elevation and the outer corners; its [`Button::flat`] buttons
/// are square and share one clip, so neither shades the other.
pub fn action_group(p: &Pal, key: impl Into<String>, action: El, menu: El) -> El {
    let buttons =
        row().grow(1.0).min_w(0.0).button_shape().clip_rounded(BUTTON_CORNER).child(action.flush()).child(menu.flush());
    let group = row().key(key.into()).items_center().button_shape().child(buttons);
    control_shadows(p).into_iter().fold(group, El::box_shadow)
}

pub use crate::pal::opaque_over;

/// Historical `.glass-surface` backdrop blur radius (kept for source compatibility; persistent
/// glass/toolbar surfaces now use opaque semantic fills via [`opaque_over`]).
pub const GLASS_BLUR: f32 = 12.0;

/// The squircle radius every button uses, icon-only or labelled (`--radius-button`).
pub const BUTTON_RADIUS: f32 = RADII.button;

/// The Rune corner radius that draws [`BUTTON_RADIUS`]'s squircle ([`crate::shape::SQUIRCLE_FIT`]).
pub const BUTTON_CORNER: f32 = crate::shape::squircle_radius(BUTTON_RADIUS);

#[cfg(test)]
mod tests {
    use aiden_theme::generated::PRESETS;
    use aiden_theme::{AppearanceConfig, Scheme, SystemAppearance, apply, preset_variant};

    use super::{Variant, look, opaque_over};
    use crate::pal::Pal;

    fn relative_luminance(c: rune::Color) -> f32 {
        0.2126 * c.r.clamp(0.0, 1.0) + 0.7152 * c.g.clamp(0.0, 1.0) + 0.0722 * c.b.clamp(0.0, 1.0)
    }

    fn contrast_ratio(a: rune::Color, b: rune::Color) -> f32 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn opaque_over_preserves_already_opaque_colors_and_composites_all_ten_presets() {
        for preset in PRESETS {
            for scheme in [Scheme::Light, Scheme::Dark] {
                for high_contrast in [false, true] {
                    for translucent in [false, true] {
                        let mut variant = preset_variant(preset.id, scheme);
                        variant.translucent_sidebar = translucent;
                        if high_contrast {
                            variant.contrast = 100.0;
                        }
                        let mut cfg = AppearanceConfig::default();
                        match scheme {
                            Scheme::Light => cfg.light = variant,
                            Scheme::Dark => cfg.dark = variant,
                        }
                        let applied = apply(
                            &cfg,
                            SystemAppearance { dark: scheme == Scheme::Dark, reduced_motion: false, high_contrast },
                        );
                        let p = Pal::new(&applied);
                        for v in [Variant::Glass, Variant::Toolbar] {
                            let l = look(&p, v, false);
                            assert_eq!(l.rest.a, 1.0, "{:?} {scheme:?} hc={high_contrast} {v:?} rest", preset.id);
                            assert_eq!(l.hover.a, 1.0, "{:?} {scheme:?} hc={high_contrast} {v:?} hover", preset.id);
                            assert!(
                                contrast_ratio(l.ink, l.rest) >= 3.0,
                                "{:?} {scheme:?} hc={high_contrast} {v:?} contrast {:.2} < 3.0",
                                preset.id,
                                contrast_ratio(l.ink, l.rest)
                            );
                        }
                        for surface in [p.background, p.context_bar, p.glass, p.sidebar] {
                            let solid = opaque_over(surface, p.window_base);
                            assert_eq!(solid.a, 1.0);
                            assert!(solid.r.is_finite() && solid.g.is_finite() && solid.b.is_finite());
                        }
                        // Bit-exact passthrough when `top` is already opaque.
                        assert_eq!(opaque_over(p.window_base, p.text), p.window_base);
                    }
                }
            }
        }
    }
}
