//! The rows, separators and headings of the Work in menu.

use aiden_theme::generated::RADII;
use aiden_ui::{Pal, Type};
use rune::{El, el, row, text};

use crate::app::App;

/// The `RadioRow` of the Work in menu (`min-h-8 rounded-control px-2 gap-2 text-regular`, a
/// 16 pill dot: checked accent with a 6 foreground dot, unchecked `bg-control-hover
/// shadow-control-pressed`).
#[allow(clippy::too_many_arguments, reason = "mirrors RadioRow's props")]
pub(super) fn radio_row(
    key: String,
    label: &str,
    meta: Option<String>,
    icon: Option<&'static rune::Icon>,
    checked: bool,
    disabled: bool,
    choose: impl Fn(&mut App) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut dot = el().size(16.0, 16.0).radius(RADII.pill).items_center().justify_center().a11y_hidden();
    if checked {
        dot = dot.fill(p.fill_accent.rest).child(el().size(6.0, 6.0).radius(RADII.pill).fill(p.fill_accent.foreground));
    } else {
        dot = dot.fill(p.control_hover);
        for shadow in p.elevation.control_pressed.iter().map(aiden_ui::pal::to_shadow) {
            dot = dot.box_shadow(shadow);
        }
    }
    let name = match &meta {
        Some(meta) => format!("{label} {meta}"),
        None => label.to_owned(),
    };
    let mut r = row()
        .key(key)
        .role("radio")
        .label(name)
        .checked(checked)
        .focusable(!disabled)
        .w_full()
        .min_h(32.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .radius(RADII.control)
        .child(dot);
    if disabled {
        r = r.disabled(true).opacity(0.45);
    } else {
        r = r.hover_fill(p.list_hover).on_press(move |s: &mut App| {
            if !checked {
                choose(s);
            }
        });
    }
    if let Some(icon) = icon {
        r = r.child(rune::icon(icon, 16.0).color(p.text3).a11y_hidden());
    }
    r = r.child(text(label.to_owned()).font(t.regular).color(p.text).truncate().grow(1.0).min_w(0.0).a11y_hidden());
    if let Some(meta) = meta {
        r = r.child(text(meta).font(t.small).color(p.text3).truncate().max_w(144.0).a11y_hidden());
    }
    r
}

pub(super) fn separator(p: &Pal) -> El {
    el().h(1.0).mx(8.0).my(4.0).fill(p.separator).a11y_hidden()
}

pub(super) fn section_label(words: &str, p: &Pal, t: &Type) -> El {
    text(words.to_owned()).font(t.small).color(p.text3).px(8.0).pt(6.0).pb(2.0).a11y_hidden()
}
