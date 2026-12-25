//! Review's Changes and Compare tabs, the chosen panel, and the chat's pull request under it
//! (`ReviewPanel`, `review-panel.tsx`).

use rune::Key;

use super::*;

/// The Review tab: its mode tabs, the mode's panel and the pull request footer.
pub fn review_tab_body(s: &App) -> El {
    let (p, t, _) = kit(s);
    let sub = s.environment_ui.review_subtab;
    let tab = |key: &'static str, name: &str, mode: ReviewSubtab| {
        Button::<App>::new(key, name)
            .variant(if sub == mode { Variant::Filled } else { Variant::Bar })
            .size(Size::Small)
            .on_press(move |s: &mut App, _| s.set_review_mode(mode))
            .build(&p, &t)
            .role("tab")
            .focusable(sub == mode)
            .focus_selected(sub == mode)
    };
    let tabs = row()
        .role("tablist")
        .label("Review source")
        .gap(4.0)
        .on_key(|s: &mut App, ev, tx| {
            let mode = match (&ev.key, s.environment_ui.review_subtab) {
                (Key::Home, _) | (Key::Left | Key::Right, ReviewSubtab::Compare) => ReviewSubtab::Changes,
                (Key::End, _) | (Key::Left | Key::Right, ReviewSubtab::Changes) => ReviewSubtab::Compare,
                _ => return false,
            };
            s.set_review_mode(mode);
            let changes = mode == ReviewSubtab::Changes;
            tx.focus(if changes { "review-subtab-changes" } else { "review-subtab-compare" }, true);
            true
        })
        .child(tab("review-subtab-changes", "Changes", ReviewSubtab::Changes))
        .child(tab("review-subtab-compare", "Compare", ReviewSubtab::Compare));
    let mut body = col()
        .key("environment-review-panel")
        .role("tabpanel")
        .label(if sub == ReviewSubtab::Compare { "Compare" } else { "Changes" })
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(row().w_full().h(40.0).items_center().px(12.0).child(tabs))
        .child(el().h(1.0).w_full().fill(p.separator))
        .child(review_body(s));
    if let Some(footer) = crate::github_pr::review_footer(s, &p, &t) {
        body = body.child(footer);
    }
    body
}
