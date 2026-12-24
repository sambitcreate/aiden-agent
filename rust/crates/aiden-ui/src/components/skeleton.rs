//! Loading placeholders: the shared page skeleton (`BotPageSkeleton`, `renderer/main/bots/bot-page-shell.tsx`)
//! and the pulse every skeleton bar carries (`motion-safe:animate-pulse`).

use aiden_theme::generated::{RADII, SETTINGS};
use rune::{El, LoopSpec, col, el, row};

use super::settings::{Chrome, card_chrome};
use crate::Pal;

/// `animate-pulse`: one breath every 2 s, from full strength to half and back.
const PULSE_PERIOD_S: f64 = 2.0;
const PULSE_LOW: f32 = 0.5;

/// Lets a placeholder breathe while its content loads. Reduce Motion holds it at full strength.
pub fn pulsing(placeholder: El) -> El {
    placeholder.looping(LoopSpec::opacity(PULSE_PERIOD_S, 0.0, 1.0, PULSE_LOW))
}

/// `BotPageSkeleton`: a status named `label` over one card per entry of `groups`, each with that
/// many rows. The rows keep a loaded field's height, so the page does not jump when it fills in.
pub fn page_skeleton(key: &str, label: &str, groups: &[usize], chrome: Chrome, p: &Pal) -> El {
    let bar = |w: f32, h: f32| pulsing(el().w(w).max_w_full().h(h).radius(RADII.pill).fill(p.control));
    let mut root = col().key(key.to_owned()).role("status").label(label.to_owned()).w_full().gap(28.0);
    for &rows in groups {
        let mut card = card_chrome(col().w_full(), chrome, p);
        for index in 0..rows {
            let mut line = row()
                .w_full()
                .min_h(64.0)
                .items_center()
                .gap(16.0)
                .px(SETTINGS.row_inset)
                .py(12.0)
                .child(col().min_w(0.0).grow(1.0).gap(8.0).child(bar(128.0, 12.0)).child(bar(224.0, 10.0)))
                .child(pulsing(el().size(96.0, 28.0).radius(RADII.control).fill(p.control)));
            if index + 1 < rows {
                line = line.child(
                    el().pin(Some(SETTINGS.row_inset), None, Some(SETTINGS.row_inset), Some(0.0))
                        .h(1.0)
                        .fill(p.separator),
                );
            }
            card = card.child(line);
        }
        root = root.child(col().w_full().gap(12.0).child(bar(112.0, 14.0).mx(4.0)).child(card));
    }
    root
}
