//! CSS `color-mix(in srgb, …)` and Tailwind opacity modifiers, computed on 8-bit sRGB (design.md
//! 2.3). Rune's `Color::mix` interpolates in linear light, so every CSS mix is done here first
//! and only the result is handed to Rune.

use crate::color::{hex_to_rgb, is_hex_color};
use crate::tokens::Rgba;

/// Parses `#RRGGBB`, `#RGB`, `rgb(R G B / A)`, `rgb(R G B)` and `rgba(R, G, B, A)`.
pub fn parse_css_color(value: &str) -> Option<Rgba> {
    let value = value.trim();
    if is_hex_color(value) {
        let [r, g, b] = hex_to_rgb(value);
        return Some(Rgba::rgb(r as u8, g as u8, b as u8));
    }
    if let Some(short) = value.strip_prefix('#')
        && short.len() == 3
    {
        let digit = |i: usize| u8::from_str_radix(short.get(i..=i)?, 16).ok().map(|v| v * 17);
        return Some(Rgba::rgb(digit(0)?, digit(1)?, digit(2)?));
    }
    let inner =
        value.strip_prefix("rgba(").or_else(|| value.strip_prefix("rgb(")).and_then(|rest| rest.strip_suffix(')'))?;
    let parts: Vec<&str> =
        inner.split(|c: char| c == ',' || c == '/' || c.is_whitespace()).filter(|part| !part.is_empty()).collect();
    let channel = |part: &str| part.parse::<f32>().ok().map(|v| v.round().clamp(0.0, 255.0) as u8);
    let alpha = match parts.get(3) {
        Some(part) => part.parse::<f32>().ok()?,
        None => 1.0,
    };
    Some(Rgba::new(channel(parts.first()?)?, channel(parts.get(1)?)?, channel(parts.get(2)?)?, alpha))
}

/// `color-mix(in srgb, color P%, transparent)`: the colour at `P%` of its alpha.
pub fn with_transparent(color: Rgba, percent: f32) -> Rgba {
    color.with_alpha(color.a * percent / 100.0)
}

/// Tailwind v4 `/N` opacity modifier (`bg-control/50`): the token's alpha times `N%`.
pub fn opacity_modifier(color: Rgba, percent: f32) -> Rgba {
    with_transparent(color, percent)
}

/// `color-mix(in srgb, a P%, b)`: premultiplied sRGB interpolation, as CSS Color 5 defines it,
/// rounded to 8-bit channels.
pub fn srgb_mix(a: Rgba, b: Rgba, percent_a: f32) -> Rgba {
    let p = (percent_a / 100.0).clamp(0.0, 1.0);
    let alpha = a.a * p + b.a * (1.0 - p);
    if alpha <= 0.0 {
        return Rgba::new(0, 0, 0, 0.0);
    }
    let channel = |x: u8, y: u8| {
        let premul = f32::from(x) * a.a * p + f32::from(y) * b.a * (1.0 - p);
        (premul / alpha).round().clamp(0.0, 255.0) as u8
    };
    Rgba::new(channel(a.r, b.r), channel(a.g, b.g), channel(a.b, b.b), alpha)
}

/// Source-over compositing of `top` onto an opaque `base`, in 8-bit sRGB (what Chromium does
/// for a translucent fill over an opaque window).
pub fn composite(base: Rgba, top: Rgba) -> Rgba {
    let t = top.a.clamp(0.0, 1.0);
    let c = |under: u8, over: u8| (f32::from(under) + (f32::from(over) - f32::from(under)) * t).round() as u8;
    Rgba::rgb(c(base.r, top.r), c(base.g, top.g), c(base.b, top.b))
}

/// `#RRGGBB` (upper case) of an opaque colour.
pub fn to_hex(color: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r, color.g, color.b)
}
