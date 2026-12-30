//! Review's Changes, Compare and Turn tabs, the chosen panel, and the chat's pull request under it
//! (`ReviewPanel`, `review-panel.tsx`).

use rune::Key;

use super::*;

/// The Review tab: its mode tabs, the mode's panel and the pull request footer.
pub fn review_tab_body(s: &App) -> El {
    let (p, t, _) = kit(s);
    let sub = s.environment_ui.review_subtab;
    // A segmented control: the chosen source is the raised pill in the well.
    let tab = |key: &'static str, name: &str, mode: ReviewSubtab| {
        let selected = sub == mode;
        let label = text(name.to_owned()).font(t.button).color(if selected { p.text } else { p.text2 });
        let button = row()
            .key(key)
            .role("tab")
            .label(name.to_owned())
            .focusable(selected)
            .focus_selected(selected)
            .press_on_return()
            .hover_group_pointer()
            .h(28.0)
            .items_center()
            .px(10.0)
            .button_shape()
            .focus_default(&p)
            .on_press(move |s: &mut App| s.set_review_mode(mode))
            .child(label.group_color(p.text));
        if selected { p.apply_shadows(button.fill(p.popover), p.elevation.control) } else { button }
    };
    let mut modes = vec![
        ("review-subtab-changes", "Changes", ReviewSubtab::Changes),
        ("review-subtab-compare", "Compare", ReviewSubtab::Compare),
    ];
    // Turns belong to a chat.
    if s.open_chat_id().is_some() || sub == ReviewSubtab::Turn {
        modes.push(("review-subtab-turn", "Turn", ReviewSubtab::Turn));
    }
    let name = modes.iter().find(|(.., mode)| *mode == sub).map_or("Changes", |(_, name, _)| name);
    let buttons: Vec<El> = modes.iter().map(|(key, name, mode)| tab(key, name, *mode)).collect();
    let tabs = row()
        .role("tablist")
        .label("Review source")
        .items_center()
        .padding(2.0)
        .radius(RADII.control)
        .fill(p.well)
        .on_key(move |s: &mut App, ev, tx| {
            let at = modes.iter().position(|(.., mode)| *mode == s.environment_ui.review_subtab).unwrap_or(0);
            let next = match &ev.key {
                Key::Home => 0,
                Key::End => modes.len() - 1,
                Key::Right => (at + 1) % modes.len(),
                Key::Left => (at + modes.len() - 1) % modes.len(),
                _ => return false,
            };
            let (key, _, mode) = modes[next];
            s.set_review_mode(mode);
            tx.focus(key, true);
            true
        })
        .children(buttons);
    let mut body = col()
        .key("environment-review-panel")
        .role("tabpanel")
        .label(name)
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
