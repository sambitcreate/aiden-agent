//! The theme chooser's tile (`.appearance-tile`, renderer/main/settings/settings.css:342-425),
//! shared by Settings and onboarding: an "Aa" swatch in the preset's own colours over its name.

use aiden_theme::generated::RADII;
use aiden_theme::{Palette, Rgba, ShadowSpec};
use rune::{Color, El, Shadow, TextStyle, col, el, icon, text};

use crate::pal::{CLEAR, Pal, to_color};
use crate::typo::Type;

/// `.appearance-tile-accent`'s shadow: `0 0 0 1.5px rgb(255 255 255 / .55), 0 1px 3px rgb(0 0 0 / .3)`.
const ACCENT_DOT_SHADOW: [ShadowSpec; 2] = [
    ShadowSpec { x: 0.0, y: 0.0, blur: 0.0, spread: 1.5, color: Rgba::new(255, 255, 255, 0.55), inset: false },
    ShadowSpec { x: 0.0, y: 1.0, blur: 3.0, spread: 0.0, color: Rgba::new(0, 0, 0, 0.3), inset: false },
];

/// An `#RRGGBB` colour as a Rune colour (transparent when it doesn't parse).
pub fn hex_color(hex: &str) -> Color {
    let [r, g, b] = aiden_theme::color::hex_to_rgb(hex);
    if r.is_nan() || g.is_nan() || b.is_nan() {
        return CLEAR;
    }
    to_color(Rgba::rgb(r as u8, g as u8, b as u8))
}

/// One tile, without its key, role and handlers: those belong to the radio group around it.
pub fn theme_tile(swatch_key: String, label: &str, palette: &Palette, checked: bool, p: &Pal, t: &Type) -> El {
    let dot =
        el().pin(None, None, Some(8.0), Some(8.0)).size(11.0, 11.0).radius(RADII.pill).fill(hex_color(palette.accent));
    let letters = TextStyle { size: 30.0, weight: 500.0, line_height: 0.0, tracking: -0.02 * 30.0, ..t.regular };
    let mut swatch = el()
        .key(swatch_key)
        .w_full()
        .aspect_ratio(1.52)
        .radius(RADII.control)
        .fill(hex_color(palette.canvas))
        .items_center()
        .justify_center()
        .child(text("Aa").font(letters).color(hex_color(palette.foreground)))
        .child(p.apply_shadows(dot, &ACCENT_DOT_SHADOW));
    swatch = p.apply_shadows(swatch, p.elevation.control);
    if checked {
        let check = el()
            .pin(None, Some(-7.0), Some(-7.0), None)
            .size(21.0, 21.0)
            .radius(RADII.pill)
            .fill(p.popover)
            .items_center()
            .justify_center()
            .box_shadow(Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 1.0, color: p.separator, inset: false })
            .child(icon(&super::controls::BOLD_CHECK, 11.0).color(p.accent));
        swatch = swatch.child(p.apply_shadows(check, p.elevation.control));
    }
    // `.appearance-tile-label`: 12 pt at the body's 1.5 line height.
    let name = text(label.to_owned())
        .font(t.small_strong.lh(18.0))
        .color(if checked { p.text } else { p.text2 })
        .px(9.0)
        .py(3.0)
        .radius(RADII.control)
        .fill(if checked { p.list_selection } else { CLEAR });
    col().min_w(0.0).items_center().gap(7.0).radius(14.0).child(swatch.a11y_hidden()).child(name)
}
