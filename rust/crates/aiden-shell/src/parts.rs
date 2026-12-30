//! Sidebar outline parts: `RowGroup` (a disclosure group: header, trailing actions, rows while
//! expanded), `SectionHeader` (label, count, optional collapse, actions) and `SelectionBar`
//! (the count and Delete / Clear selection under the list).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_shell_core::sidebar::DropPlacement;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::CLEAR;
use aiden_ui::shape::ShapeExt;
use rune::{Drag, El, Tx, col, el, icon, row, text};

use crate::chat_row::{ROW_HEIGHT, RowAction};
use crate::look::Look;

/// Drag handler on a workspace group header (manual workspace reordering).
pub type GroupDrag<S> = Rc<dyn Fn(&mut S, &mut Drag, &mut Tx)>;

/// TS `RowGroup`'s header: a row button labelled `Expand X` / `Collapse X` with
/// `aria-expanded`, the disclosure chevron and the group's glyph, then `actions`. The rows
/// follow only while expanded.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn row_group<S: 'static>(
    key: &str,
    expanded: bool,
    glyph: &'static rune::Icon,
    title: &str,
    accessible_name: &str,
    tab_stop: bool,
    on_toggle: RowAction<S>,
    actions: Option<El>,
    rows: Vec<El>,
    look: &Look,
) -> El {
    row_group_draggable(
        key,
        expanded,
        glyph,
        title,
        accessible_name,
        tab_stop,
        on_toggle,
        actions,
        rows,
        None,
        None,
        look,
    )
}

/// [`row_group`] with optional manual-sort drag reordering and drop indicator.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn row_group_draggable<S: 'static>(
    key: &str,
    expanded: bool,
    glyph: &'static rune::Icon,
    title: &str,
    accessible_name: &str,
    tab_stop: bool,
    on_toggle: RowAction<S>,
    actions: Option<El>,
    rows: Vec<El>,
    drop_indicator: Option<DropPlacement>,
    on_drag: Option<GroupDrag<S>>,
    look: &Look,
) -> El {
    let p = &look.p;
    let mut header = row()
        .key(key.to_owned())
        .role("button")
        .label(format!("{} {accessible_name}", if expanded { "Collapse" } else { "Expand" }))
        .expanded(expanded)
        .grow(1.0)
        .min_w(0.0)
        .min_h(ROW_HEIGHT)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        .button_shape()
        .fill(CLEAR)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .focusable(true)
        .press_on_return()
        .tab_index(if tab_stop { 0 } else { -1 })
        .child(
            row()
                .items_center()
                .gap(6.0)
                .a11y_hidden()
                .child(icon(if expanded { &lucide::CHEVRON_DOWN } else { &lucide::CHEVRON_RIGHT }, 18.0).color(p.text2))
                .child(icon(glyph, 18.0).color(p.text2)),
        )
        .child(text(title.to_owned()).font(look.t.regular).color(p.text).truncate().grow(1.0).min_w(0.0))
        .on_press(move |s: &mut S, tx: &mut Tx| on_toggle(s, tx));
    if let Some(drag) = &on_drag {
        let drag = drag.clone();
        header = header.drag_threshold(4.0).on_drag(move |s: &mut S, g, tx| drag(s, g, tx));
    }
    let mut head =
        row().key(format!("{key}-head")).w_full().items_center().gap(2.0).hover_group_pointer().child(header);
    if let Some(a) = actions {
        head = head.child(a);
    }
    if let Some(drag) = on_drag {
        head = head.drag_threshold(4.0).on_drag(move |s: &mut S, g, tx| drag(s, g, tx));
    }
    let indicator = || el().key(format!("{key}-drop-indicator")).h(2.0).w_full().radius(RADII.pill).fill(p.accent);
    let mut group = col().key(format!("{key}-group")).w_full();
    if drop_indicator == Some(DropPlacement::Before) {
        group = group.child(indicator());
    }
    group = group.child(head);
    if expanded {
        let mut body = col().key(format!("{key}-rows")).w_full().gap(2.0);
        body.extend_children(rows);
        group = group.child(body);
    }
    if drop_indicator == Some(DropPlacement::After) {
        group = group.child(indicator());
    }
    group
}

/// TS `SectionHeader`: the label (a disclosure button when `collapse` is given), its count, then
/// trailing actions.
pub fn section_header<S: 'static>(
    key: &str,
    label: &str,
    count: Option<usize>,
    collapse: Option<(bool, RowAction<S>)>,
    actions: Option<El>,
    look: &Look,
) -> El {
    section_header_with_accessory(key, label, count, None, collapse, actions, look)
}

/// TS `SectionHeader` with an optional `accessory` beside the label (e.g. the Inbox Beta badge
/// and machine-filter chip).
pub fn section_header_with_accessory<S: 'static>(
    key: &str,
    label: &str,
    count: Option<usize>,
    accessory: Option<El>,
    collapse: Option<(bool, RowAction<S>)>,
    actions: Option<El>,
    look: &Look,
) -> El {
    let p = &look.p;
    let count_el = count.map(|n| text(n.to_string()).font(look.t.small_strong).color(p.text4));
    let heading = match collapse {
        Some((expanded, toggle)) => {
            let mut b = row()
                .key(format!("{key}-toggle"))
                .role("button")
                .label(match count {
                    Some(n) => format!("{label} {n}"),
                    None => label.to_owned(),
                })
                .expanded(expanded)
                .focusable(true)
                .items_center()
                .gap(4.0)
                .button_shape()
                .child(icon(if expanded { &lucide::CHEVRON_DOWN } else { &lucide::CHEVRON_RIGHT }, 14.0).color(p.text3))
                .child(text(label.to_owned()).font(look.t.small_strong).color(p.text3).truncate())
                .on_press(move |s: &mut S, tx: &mut Tx| toggle(s, tx));
            if let Some(c) = count_el {
                b = b.child(c);
            }
            b
        }
        None => {
            let mut r = row()
                .key(format!("{key}-label"))
                .items_center()
                .gap(4.0)
                .min_w(0.0)
                .child(text(label.to_owned()).font(look.t.small_strong).color(p.text3).truncate());
            if let Some(c) = count_el {
                r = r.child(c);
            }
            r
        }
    };
    let leading = match accessory {
        Some(acc) => row().items_center().gap(6.0).min_w(0.0).child(heading).child(acc),
        None => heading,
    };
    let mut h = row().key(key.to_owned()).w_full().items_center().justify_between().gap(8.0).child(leading);
    if let Some(a) = actions {
        h = h.child(a);
    }
    h
}

/// TS `SelectionBar`: `n selected`, Delete, and Clear selection (Escape).
pub fn selection_bar<S: 'static>(count: usize, on_delete: RowAction<S>, on_clear: RowAction<S>, look: &Look) -> El {
    let p = &look.p;
    row()
        .key("selection-bar")
        .role("group")
        .label("Selected chats")
        .mx(10.0)
        .mb(8.0)
        .items_center()
        .gap(4.0)
        .radius(RADII.control)
        .fill(p.control.alpha(p.control.a * 0.5))
        .py(4.0)
        .pr(4.0)
        .pl(10.0)
        .child(
            text(format!("{count} selected"))
                .key("selection-bar-count")
                .role("status")
                .font(look.t.small)
                .color(p.text2)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::<S>::new("selection-bar-delete", "Delete")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::TRASH_2)
                .on_press(move |s: &mut S, tx| on_delete(s, tx))
                .build(p, &look.t),
        )
        .child(
            Button::<S>::new("selection-bar-clear", "Clear selection")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::X)
                .icon_only()
                .on_press(move |s: &mut S, tx| on_clear(s, tx))
                .build(p, &look.t)
                .help("Clear selection")
                .shortcut_hint("Escape"),
        )
}

/// An empty, loading or error state inside a list (`EmptyState placement="inline"`).
pub fn inline_state(key: &str, title: &str, description: &str, alert: bool, look: &Look) -> El {
    let p = &look.p;
    let mut c = col()
        .key(key.to_owned())
        .role(if alert { "alert" } else { "status" })
        .items_center()
        .w_full()
        .px(24.0)
        .py(24.0)
        .child(text(title.to_owned()).font(look.t.strong).color(p.text))
        // `text-center` with `max-w-sm`: the description wraps at the sidebar's content width
        // (the column centres it), not at its 384 pt cap.
        .child(
            text(description.to_owned())
                .font(look.t.small)
                .color(p.text2)
                .mt(4.0)
                .w_full()
                .max_w(384.0)
                .align(rune::Align::Center)
                .wrap(),
        );
    if alert {
        c = c.label(title.to_owned());
    }
    el().w_full().child(c)
}
