//! The composer's Rune views.

pub mod approvals;
pub mod btw_card;
pub mod callbacks;
pub mod chip_popover;
pub mod commands;
pub mod context_breakdown;
pub mod context_panel;
pub mod design;
pub mod follow_through_chips;
pub mod goal_bar;
pub mod grabbed_chips;
pub mod headline;
pub mod history;
pub mod mentions;
pub mod meter;
pub mod notices;
pub mod picker;
pub mod question;
pub mod quote_chips;
pub mod review_comment_chips;
pub mod shell;
pub mod started_chats_chip;
pub mod subagent_composer_pill;
pub mod todo;

use aiden_theme::Scheme;
use aiden_ui::pal::to_shadow;
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

/// The palette and type for a view: the host's applied appearance, or the built-in fallback at
/// 14 pt when it has none.
pub(crate) fn kit<H: crate::ComposerHost>(host: &H, cx: &Cx<H>) -> (Pal, Type) {
    match host.appearance() {
        Some(applied) => (Pal::new(applied), Type::of(applied)),
        None => (Pal::fallback(if cx.system_dark() { Scheme::Dark } else { Scheme::Light }), Type::at(14.0, 12.0)),
    }
}

/// Visually hidden, still read (`sr-only`).
pub(crate) fn sr_only(e: El) -> El {
    e.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

/// CSS `color-mix(in srgb, a P%, b)`: premultiplied interpolation of the sRGB-encoded channels
/// (Rune's own `Color::mix` works in linear light, which is not what the stylesheet computes).
pub(crate) fn css_mix(a: rune::Color, b: rune::Color, percent_a: f32) -> rune::Color {
    use rune::color::{srgb_decode, srgb_encode};
    let p = (percent_a / 100.0).clamp(0.0, 1.0);
    let alpha = a.a * p + b.a * (1.0 - p);
    if alpha <= 0.0 {
        return rune::Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    }
    let channel = |x: f32, y: f32| srgb_decode((srgb_encode(x) * a.a * p + srgb_encode(y) * b.a * (1.0 - p)) / alpha);
    rune::Color { r: channel(a.r, b.r), g: channel(a.g, b.g), b: channel(a.b, b.b), a: alpha }
}

/// Adds every layer of an elevation.
pub(crate) fn shadows(mut e: El, layers: &[aiden_theme::ShadowSpec]) -> El {
    for s in layers {
        e = e.box_shadow(to_shadow(s));
    }
    e
}
