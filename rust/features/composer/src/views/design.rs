//! Design mode composer surfaces: `DesignCommentTray` (`design-comment-tray.tsx`) and
//! `DesignElementChips` (`design-element-chips.tsx`).

use aiden_icons::lucide;
use aiden_ui::ShapeExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, LiveRegion, Tx, col, el, icon, row, text};

use super::shell::{
    COMPOSER_INPUT_KEY, active_design_comment_tray, comment_send_pending_for_open_chat, element_chips_live, submit,
};
use super::{shadows, sr_only};
use crate::ComposerHost;
use crate::design::{DesignChip, design_chip_detail, design_chip_labels};

/// Key of the design comment tray region.
pub const DESIGN_COMMENT_TRAY_KEY: &str = "design-comment-tray";
/// Key of the Send button inside the design comment tray.
pub const DESIGN_COMMENT_TRAY_SEND_KEY: &str = "design-comment-tray-send";
/// Key of the design element chips row.
pub const DESIGN_ELEMENT_CHIPS_KEY: &str = "design-element-chips";

/// Key of the remove button for design element chip `id`.
pub fn design_element_chip_remove_key(id: &str) -> String {
    format!("design-element-chip-remove-{id}")
}

/// `DesignCommentTray` (`design-comment-tray.tsx`): docked above the composer while design
/// comments wait to go to Aiden.
pub(crate) fn design_comment_tray<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let Some(tray) = active_design_comment_tray(host) else {
        return el();
    };
    let snap = host.snapshot();
    let state = host.composer();
    let count = tray.comments.len();
    let title = format!("{count} {} for Aiden", if count == 1 { "comment" } else { "comments" });
    let expanded = state.design_comments_expanded;
    let disabled = state.sending
        || comment_send_pending_for_open_chat(host)
        || (!snap.ready && !snap.is_generating)
        || snap.stopping;

    let toggle = Button::<H>::new("design-comment-tray-toggle", title.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .expanded(expanded)
        .on_press(|h: &mut H, _| {
            let st = h.composer_mut();
            st.design_comments_expanded = !st.design_comments_expanded;
        })
        .content(
            row()
                .items_center()
                .grow(1.0)
                .gap(6.0)
                .min_w(0.0)
                .child(icon(&lucide::MESSAGE_CIRCLE, 16.0).color(p.text2).a11y_hidden())
                .child(text(title).font(t.button).color(p.text).truncate().min_w(0.0))
                .child(
                    icon(if expanded { &lucide::CHEVRON_UP } else { &lucide::CHEVRON_DOWN }, 16.0)
                        .color(p.text2)
                        .a11y_hidden(),
                ),
        )
        .build(p, t)
        .grow(1.0)
        .min_w(0.0);

    let send_btn = Button::<H>::new(DESIGN_COMMENT_TRAY_SEND_KEY, "Send")
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(disabled)
        .on_press(|h: &mut H, tx| submit(h, tx))
        .build(p, t);

    let mut card = col()
        .key(DESIGN_COMMENT_TRAY_KEY)
        .role("region")
        .label("Design comments for Aiden")
        .mx(12.0)
        .mb(6.0)
        .padding(4.0)
        .radius(aiden_theme::generated::RADII.button)
        .fill(p.popover)
        .child(row().w_full().items_center().gap(4.0).child(toggle).child(send_btn));

    if expanded {
        let mut list = col().role("list").w_full().mt(4.0).max_h(192.0).scroll(rune::ScrollSpec::default());
        for comment in &tray.comments {
            let open_id = comment.id.clone();
            let remove_id = comment.id.clone();
            let item = row()
                .key(format!("design-comment-item-{}", comment.id))
                .role("listitem")
                .w_full()
                .items_center()
                .gap(4.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .child(
                    col()
                        .key(format!("design-comment-open-{}", comment.id))
                        .role("button")
                        .label(format!("{} {}", comment.label, comment.note))
                        .focusable(true)
                        .grow(1.0)
                        .min_w(0.0)
                        .px(8.0)
                        .py(4.0)
                        .button_shape()
                        .on_press(move |h: &mut H, _tx: &mut Tx| h.open_design_comment(&open_id))
                        .child(text(comment.label.clone()).font(t.small).color(p.text2).truncate())
                        .child(text(comment.note.clone()).font(t.regular).color(p.text).truncate()),
                )
                .child(
                    Button::<H>::new(
                        format!("design-comment-remove-{}", comment.id),
                        format!("Keep \"{}\" as a comment", comment.note),
                    )
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::X)
                    .icon_only()
                    .on_press(move |h: &mut H, _| h.remove_design_comment(&remove_id))
                    .build(p, t)
                    .help("Take out of the tray"),
                );
            list = list.child(item);
        }
        card = card.child(list);
    }

    shadows(card, p.elevation.control)
}

fn remove_chip_at(h: &mut dyn ComposerHost, index: usize, label: &str, tx: &mut Tx) {
    let chat_id = h.snapshot().chat_id.clone();
    let Some(store) = h.design_element_chip_store() else { return };
    let next_focus = {
        let mut s = store.borrow_mut();
        let Some(chip_id) = s.chips(&chat_id).get(index).map(|c| c.id().to_owned()) else {
            return;
        };
        s.remove(&chat_id, &chip_id);
        let remaining = s.chips(&chat_id);
        if remaining.is_empty() {
            None
        } else {
            let next_idx = index.min(remaining.len() - 1);
            Some(design_element_chip_remove_key(remaining[next_idx].id()))
        }
    };
    let announcement = format!("Removed {label}");
    let st = h.composer_mut();
    st.design_chip_announcement =
        if st.design_chip_announcement == announcement { format!("{announcement}\u{00a0}") } else { announcement };
    match next_focus {
        Some(key) => tx.focus(key, false),
        None => tx.focus(COMPOSER_INPUT_KEY, false),
    }
}

/// `DesignElementChips` (`design-element-chips.tsx`): chips above the editor for elements and
/// errors pointed at on the design canvas.
pub(crate) fn design_element_chips<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> Option<El> {
    if !element_chips_live(host) {
        return None;
    }
    if host.has_host_design_chips() {
        return host.host_design_chips(p, t);
    }
    let store = host.design_element_chip_store()?;
    let chat_id = &host.snapshot().chat_id;
    let chips: Vec<DesignChip> = store.borrow().chips(chat_id).to_vec();
    if chips.is_empty() {
        return None;
    }
    let state = host.composer();
    let disabled = state.sending || comment_send_pending_for_open_chat(host);
    let labels = design_chip_labels(&chips);
    let radius = aiden_theme::generated::RADII.control;

    let mut list = row()
        .key(DESIGN_ELEMENT_CHIPS_KEY)
        .role("list")
        .label("Design elements for Aiden")
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .px(6.0)
        .mb(6.0);

    for (index, chip) in chips.iter().enumerate() {
        let label = labels[index].clone();
        let detail = design_chip_detail(chip);
        let title = if detail.is_empty() { label.clone() } else { format!("{label} · {detail}") };
        let (fill, glyph, glyph_color) = match chip {
            DesignChip::Error(_) => (p.status(Tone::Red).surface, &lucide::TRIANGLE_ALERT, p.status(Tone::Red).ink),
            DesignChip::Element(_) => (p.status(Tone::Accent).surface, &lucide::SCAN_SEARCH, p.accent_text),
        };
        let remove_label_click = label.clone();
        let remove_label_key = label.clone();
        let remove_btn = row()
            .key(design_element_chip_remove_key(chip.id()))
            .role("button")
            .label(format!("Remove {label}"))
            .disabled(disabled)
            .focusable(!disabled)
            .w(40.0)
            .h(40.0)
            .items_center()
            .justify_center()
            .radius(radius)
            .hover_fill(p.list_hover)
            .focus_fill(p.list_selection)
            .child(icon(&lucide::X, 14.0).color(p.text3).a11y_hidden())
            .on_press(move |h: &mut H, tx: &mut Tx| {
                if !h.composer().sending && !comment_send_pending_for_open_chat(h) {
                    remove_chip_at(h, index, &remove_label_click, tx);
                }
            })
            .on_key(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                if matches!(ev.key, Key::Backspace | Key::Delete)
                    && !ev.mods.cmd
                    && !ev.mods.ctrl
                    && !ev.mods.alt
                    && !h.composer().sending
                    && !comment_send_pending_for_open_chat(h)
                {
                    remove_chip_at(h, index, &remove_label_key, tx);
                    return true;
                }
                false
            });
        let item = row()
            .key(format!("design-element-chip-{}", chip.id()))
            .role("listitem")
            .help(title)
            .items_center()
            .gap(6.0)
            .min_h(40.0)
            .pl(8.0)
            .pr(0.0)
            .radius(radius)
            .fill(fill)
            .child(icon(glyph, 14.0).color(glyph_color).a11y_hidden())
            .child(text(label).font(t.small_strong).color(p.text).truncate().max_w(256.0))
            .child(remove_btn);
        list = list.child(item);
    }

    let announcement = state.design_chip_announcement.clone();
    Some(col().w_full().child(list).child(sr_only(text(announcement).role("status").live_region(LiveRegion::Polite))))
}
