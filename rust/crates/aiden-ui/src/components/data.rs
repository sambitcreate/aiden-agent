//! `Stat`, `DataTable` and `Disclosure` (`ui-primitives.tsx`).

use aiden_theme::generated::RADII;
use rune::{El, col, el, row, text};

use crate::components::text::{Ink, Step, styled};
use crate::focus::FocusExt;
use crate::pal::Pal;
use crate::typo::{TABULAR, Type};

/// `Stat`: label, value, optional trend (`+12%`) and caption.
pub fn stat(label: &str, value: &str, trend: Option<f64>, caption: Option<&str>, p: &Pal, t: &Type) -> El {
    let mut c = col()
        .gap(2.0)
        .child(styled(label, Step::Small, Ink::Secondary, p, t))
        .child(text(value).font(t.heading2.features(TABULAR)).color(p.text));
    if let Some(trend) = trend {
        let pct = (trend * 100.0).round();
        let (sign, ink) = if trend >= 0.0 { ("+", Ink::Green) } else { ("", Ink::Red) };
        let mut r = row().gap(6.0).child(styled(format!("{sign}{pct}%"), Step::SmallStrong, ink, p, t));
        if let Some(cap) = caption {
            r = r.child(styled(cap, Step::Small, Ink::Tertiary, p, t));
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
        c.child(styled(
            s,
            if header { Step::SmallStrong } else { Step::Regular },
            if header { Ink::Tertiary } else { Ink::Primary },
            p,
            t,
        ))
    };
    let mut table = col().role("table").label(caption.to_owned()).radius(RADII.card).fill(p.well);
    table = table.child(row().role("row").children(columns.iter().map(|c| cell(&c.label, c.align_end, true))));
    for r in rows {
        table =
            table.child(row().role("row").children(columns.iter().zip(r).map(|(c, v)| cell(v, c.align_end, false))));
    }
    table
}

/// `Disclosure`: a button that shows or hides its body.
pub fn disclosure<S: 'static>(
    key: &str,
    title: &str,
    open: bool,
    body: El,
    toggle: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let trigger = el()
        .key(key.to_owned())
        .role("button")
        .label(title.to_owned())
        .focusable(true)
        .expanded(open)
        .radius(RADII.menu)
        .px(8.0)
        .py(4.0)
        .hover_fill(p.list_hover)
        .focus_default(p)
        .child(styled(title, Step::Strong, Ink::Primary, p, t))
        .on_press(toggle);
    let mut c = col().child(trigger);
    if open {
        c = c.child(body);
    }
    c
}
