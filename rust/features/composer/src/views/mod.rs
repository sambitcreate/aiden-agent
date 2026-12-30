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

pub(crate) use aiden_ui::pal::css_mix;

/// Adds every layer of an elevation.
pub(crate) fn shadows(mut e: El, layers: &[aiden_theme::ShadowSpec]) -> El {
    for s in layers {
        e = e.box_shadow(to_shadow(s));
    }
    e
}
