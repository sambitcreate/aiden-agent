//! `Stat`, `DataTable` and `Disclosure` (`ui-primitives.tsx`).

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use rune::{El, col, el, icon, row, text};

use crate::components::text::{Ink, Step, styled};
use crate::focus::FocusExt;
use crate::pal::{Pal, Tone};
use crate::typo::{TABULAR, Type};

/// `Stat`: label, value, optional trend (`+12%`) and caption.
pub fn stat(label: &str, value: &str, trend: Option<f64>, caption: Option<&str>, p: &Pal, t: &Type) -> El {
    let mut c = col()
        .gap(2.0)
        .child(styled(label, Step::Small, Ink::Secondary, p, t))
        .child(text(value).font(t.heading1.features(TABULAR)).color(p.text));
    if trend.is_some() || caption.is_some() {
        let mut r = row().items_center().gap(4.0);
        if let Some(trend) = trend {
            let up = trend >= 0.0;
            let pct = (trend * 100.0).round();
            let (sign, ink, glyph, color) = if up {
                ("+", Ink::Green, &lucide::TRENDING_UP, p.status(Tone::Green).ink)
            } else {
                ("", Ink::Red, &lucide::TRENDING_DOWN, p.status(Tone::Red).ink)
            };
            let trend_el = row().items_center().gap(2.0).child(icon(glyph, 14.0).color(color)).child(
                text(format!("{sign}{pct}%")).font(t.small.features(TABULAR)).color(match ink {
                    Ink::Green => p.status(Tone::Green).ink,
                    _ => p.status(Tone::Red).ink,
                }),
            );
            r = r.child(trend_el);
        }
        if let Some(cap) = caption {
            r = r.child(styled(cap, Step::Small, Ink::Secondary, p, t));
        }
        c = c.child(r);
    }
    c
}

/// A column of a `DataTable`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub key: String,
    pub label: String,
    pub align_end: bool,
}

/// `DataTable`: a captioned table with column headers and rows.
pub fn data_table(caption: &str, columns: &[Column], rows: &[Vec<String>], p: &Pal, t: &Type) -> El {
    let cell = |s: &str, end: bool, header: bool| {
        let mut c =
            el().grow(1.0).px(8.0).py(6.0).role(if header { "columnheader" } else { "cell" }).label(s.to_owned());
        if end {
            c = c.justify_end();
        }
        let body = if header {
            styled(s, Step::SmallStrong, Ink::Secondary, p, t)
        } else if end {
            text(s.to_owned()).font(t.small.features(TABULAR)).color(p.text)
        } else {
            styled(s, Step::Small, Ink::Primary, p, t)
        };
        c.child(body)
    };
    let mut table = col().role("table").label(caption.to_owned()).w_full();
    table = table.child(
        row()
            .role("row")
            .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
            .children(columns.iter().map(|c| cell(&c.label, c.align_end, true))),
    );
    let last = rows.len().saturating_sub(1);
    for (i, r) in rows.iter().enumerate() {
        let mut row_el = row().role("row").children(columns.iter().zip(r).map(|(c, v)| cell(v, c.align_end, false)));
        if i < last {
            row_el = row_el.border_sides([0.0, 0.0, 1.0, 0.0], p.separator);
        }
        table = table.child(row_el);
    }
    table
}

/// `Disclosure`: a button that shows or hides its body (`ui-primitives.tsx`, `#1139`).
pub fn disclosure<S: 'static>(
    key: &str,
    title: &str,
    open: bool,
    body: El,
    toggle: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let trigger = row()
        .key(key.to_owned())
        .role("button")
        .label(title.to_owned())
        .focusable(true)
        .expanded(open)
        .items_center()
        .gap(6.0)
        .radius(RADII.menu)
        .px(8.0)
        .py(4.0)
        .hover_fill(p.list_hover)
        .focus_default(p)
        .child(
            icon(&lucide::CHEVRON_RIGHT, 14.0)
                .color(p.text)
                .icon_rotation(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 })
                .a11y_hidden(),
        )
        .child(styled(title, Step::Strong, Ink::Primary, p, t))
        .on_press(toggle)
        .press_on_return();
    let mut c = col().items_start().gap(4.0).child(trigger);
    if open {
        c = c.child(body);
    }
    c
}
