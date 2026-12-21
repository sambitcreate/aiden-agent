//! Settings chrome (design.md 2.10): `FieldSet`, `Field`, `FieldRowButton`, `SettingsDisclosure`,
//! each with the `settings()` variant (`styles.css:1237-1365`).

use aiden_theme::generated::{RADII, SETTINGS};
use rune::{El, Tx, col, el, icon, row, text};

use crate::focus::FocusExt;
use crate::pal::Pal;
use crate::typo::Type;

/// Which chrome a FieldSet/Field draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chrome {
    #[default]
    Default,
    /// Settings pages: card radius 16, popover 72% fill plus control elevation, no border.
    Settings,
}

/// The settings card fill: `color-mix(surface-popover 72%, transparent)`.
pub fn settings_card_fill(p: &Pal) -> rune::Color {
    p.popover.alpha(p.popover.a * SETTINGS.card_fill_popover_percent / 100.0)
}

/// `FieldSet`: a titled card of rows.
pub fn field_set(
    key: &str,
    title: &str,
    description: Option<&str>,
    rows: Vec<El>,
    chrome: Chrome,
    p: &Pal,
    t: &Type,
) -> El {
    field_set_with(key, title, FieldSetHead::default(), description, rows, chrome, p, t)
}

/// What sits beside a `FieldSet` title: an `InfoHint` trigger and a trailing action.
#[derive(Default)]
pub struct FieldSetHead {
    pub hint: Option<El>,
    pub action: Option<El>,
}

/// `FieldSet` with a hint beside the title and an action at the end of the header row. The set
/// itself is not a group: React renders a plain section with a heading.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn field_set_with(
    key: &str,
    title: &str,
    extras: FieldSetHead,
    description: Option<&str>,
    rows: Vec<El>,
    chrome: Chrome,
    p: &Pal,
    t: &Type,
) -> El {
    let (title_style, header) = match chrome {
        // The `text-large-strong` utility sets no weight and preflight makes headings inherit
        // it, so the default title draws at 400.
        Chrome::Default => (t.large_plain, col().mb(12.0).px(16.0).gap(6.0)),
        Chrome::Settings => (t.settings_group, col().mx(4.0).mb(12.0).gap(6.0)),
    };
    let mut title_row = row()
        .items_center()
        .gap(6.0)
        .child(text(title.to_owned()).role("heading").level(2).font(title_style).color(p.text));
    if let Some(hint) = extras.hint {
        title_row = title_row.child(hint);
    }
    if let Some(action) = extras.action {
        title_row = title_row.child(el().grow(1.0)).child(action);
    }
    let mut head = header.child(title_row);
    if let Some(d) = description {
        head = head.child(text(d.to_owned()).font(t.small).color(p.text2).wrap());
    }
    let mut card = card_chrome(col().key(format!("{key}-card")), chrome, p);
    let n = rows.len();
    for (i, r) in rows.into_iter().enumerate() {
        // React draws `.settings-field::after` as an absolutely positioned hairline: it adds no
        // layout, so the fields after the first keep their exact height.
        let r = if i + 1 < n {
            r.child(
                el().pin(Some(SETTINGS.row_inset), None, Some(SETTINGS.row_inset), Some(0.0)).h(1.0).fill(p.separator),
            )
        } else {
            r
        };
        card = card.child(r);
    }
    col().key(key.to_owned()).mb(28.0).child(head).child(card)
}

/// The card behind a `FieldSet` and a `SettingsDisclosure`: `rounded-card bg-well`, or on
/// settings pages radius 16, the 72% popover fill and control elevation (`.settings-card`).
fn card_chrome(card: El, chrome: Chrome, p: &Pal) -> El {
    match chrome {
        Chrome::Default => card.radius(RADII.card).fill(p.well),
        Chrome::Settings => {
            let c = card.radius(SETTINGS.card_radius).fill(settings_card_fill(p));
            p.apply_shadows(c, p.elevation.control)
        }
    }
}

/// `Field`: a labelled row with a control on the right.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn field(
    key: &str,
    label: &str,
    description: Option<&str>,
    control: El,
    layout: FieldLayout,
    chrome: Chrome,
    p: &Pal,
    t: &Type,
) -> El {
    field_with(key, label, None, description, control, layout, chrome, p, t)
}

/// `Field` with an `InfoHint` trigger beside the label (kept out of the row's accessible name).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn field_with(
    key: &str,
    label: &str,
    hint: Option<El>,
    description: Option<&str>,
    control: El,
    layout: FieldLayout,
    chrome: Chrome,
    p: &Pal,
    t: &Type,
) -> El {
    // `text-strong` alone: the utility sets no weight, so the label draws at 400.
    let mut label_row =
        row().items_center().gap(6.0).child(text(label.to_owned()).font(t.strong_plain).color(p.text).min_w(0.0));
    if let Some(hint) = hint {
        label_row = label_row.child(hint);
    }
    let mut copy = col().min_w(0.0).child(label_row);
    if let Some(d) = description {
        copy = copy.child(text(d.to_owned()).font(t.small).color(p.text2).mt(2.0).wrap());
    }
    let base = match (chrome, layout) {
        (_, FieldLayout::Trailing) => {
            row().items_center().child(copy.grow(1.0)).child(row().justify_end().child(control))
        }
        // `grid-cols-[minmax(120px,0.8fr)_minmax(160px,1.2fr)]`.
        (Chrome::Default, FieldLayout::Split) => row()
            .items_center()
            .child(copy.grow(0.8).w(0.0).min_w(120.0))
            .child(row().grow(1.2).w(0.0).min_w(160.0).justify_end().child(control.w_full())),
        // `.settings-page .settings-field-horizontal`: `minmax(0,1fr) minmax(0,1fr)`; a split
        // control (text field or select) fills its half-width column.
        (Chrome::Settings, FieldLayout::Split) => row()
            .items_center()
            .child(copy.grow(1.0).w(0.0))
            .child(row().grow(1.0).w(0.0).min_w(0.0).justify_end().child(control.w_full())),
        (_, FieldLayout::Vertical) => col().child(copy).child(control.w_full()),
    };
    let base = base.key(key.to_owned()).role("group").label(label.to_owned()).w_full();
    match (chrome, layout) {
        // `.settings-page .settings-field` applies to vertical fields too.
        (Chrome::Settings, _) => base.px(SETTINGS.row_inset).py(12.0).min_h(64.0).gap(SETTINGS.row_gap),
        // `flex flex-col gap-3 p-4`.
        (Chrome::Default, FieldLayout::Vertical) => base.padding(16.0).gap(12.0),
        (Chrome::Default, _) => base.padding(16.0).gap(20.0).min_h(48.0),
    }
}

/// How a `Field` lays out its control (`orientation` plus the `has-[[role=switch]]` grid).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldLayout {
    /// A compact trailing control (switch, button, badge): `minmax(0,1fr) auto`.
    #[default]
    Trailing,
    /// A text field or select: `0.8fr`/`1.2fr` columns (min 120/160), or two equal columns on
    /// settings pages; the control fills its column.
    Split,
    /// `orientation="vertical"`: the control stacks under the label, 12 apart.
    Vertical,
}

/// `FieldRowButton`: a flush clickable row, `min-h 56 px 16 py 12 gap 12`, inset ring, with an
/// optional `leading` icon or avatar in secondary ink. The accessible name reads title,
/// description and the text `trailing` adds (as the React button reads its content).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn field_row_button<S: 'static>(
    key: &str,
    leading: Option<El>,
    title: &str,
    description: Option<&str>,
    trailing: Option<(El, &str)>,
    press: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    field_row_button_tx(key, leading, title, description, trailing, move |s: &mut S, _: &mut Tx| press(s), p, t)
}

/// [`field_row_button`] whose press also gets the event, for a row that moves focus.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn field_row_button_tx<S: 'static>(
    key: &str,
    leading: Option<El>,
    title: &str,
    description: Option<&str>,
    trailing: Option<(El, &str)>,
    press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    // `text-strong font-medium`: this title does carry the weight.
    let mut copy =
        col().gap(2.0).grow(1.0).min_w(0.0).child(text(title.to_owned()).font(t.strong).color(p.text).truncate());
    let name = match description {
        Some(d) => {
            copy = copy.child(text(d.to_owned()).font(t.small).color(p.text2).truncate());
            format!("{title} {d}")
        }
        None => title.to_owned(),
    };
    let name = match &trailing {
        Some((_, extra)) if !extra.is_empty() => format!("{name} {extra}"),
        _ => name,
    };
    let mut r = row()
        .key(key.to_owned())
        .role("button")
        .label(name)
        .focusable(true)
        .items_center()
        .min_h(56.0)
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .radius(0.0)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_inset(p);
    if let Some(lead) = leading {
        // `inline-flex shrink-0 items-center text-secondary`.
        r = r.child(row().items_center().child(lead.color(p.text2)));
    }
    r = r.child(copy);
    if let Some((tr, _)) = trailing {
        // `inline-flex shrink-0 items-center gap-1.5 text-small text-secondary`.
        r = r.child(row().items_center().gap(6.0).child(tr));
    }
    r.on_press(press)
}

/// `FieldRowButton`'s `data-shape`.
pub const FIELD_ROW_SHAPE: &str = "flush";

/// `SettingsDisclosure`: a card (`settings-card rounded-card bg-well mb-7`, the settings chrome on
/// settings pages) whose summary row is `min-h 56 px 16 py 12 gap 12` with a list-hover fill,
/// title large-strong at the inherited weight, summary small secondary, chevron 16 turning 180°,
/// and an optional badge after the title. The body sits under a 1 px separator. Closed content
/// stays mounted (`<details>`), laid out at zero height and inert, so a half-filled form survives
/// a fold. Its name reads title, badge and summary, as the `<summary>` does.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn settings_disclosure<S: 'static>(
    key: &str,
    title: &str,
    summary: Option<&str>,
    badge: Option<(&str, crate::components::text::BadgeColor)>,
    open: bool,
    body: El,
    toggle: impl Fn(&mut S) + 'static,
    chrome: Chrome,
    p: &Pal,
    t: &Type,
) -> El {
    let mut title_row = row().items_center().gap(8.0).child(text(title.to_owned()).font(t.large_plain).color(p.text));
    let mut name = title.to_owned();
    if let Some((b, color)) = badge {
        title_row = title_row.child(crate::components::text::badge(b, color, false, p, t));
        name = format!("{name} {b}");
    }
    let mut copy = col().gap(2.0).grow(1.0).min_w(0.0).child(title_row);
    if let Some(s) = summary {
        copy = copy.child(text(s.to_owned()).font(t.small).color(p.text2).truncate());
        name = format!("{name} {s}");
    }
    let r = match chrome {
        Chrome::Default => RADII.card,
        Chrome::Settings => SETTINGS.card_radius,
    };
    let head = row()
        .key(key.to_owned())
        .role("button")
        .label(name)
        .expanded(open)
        .focusable(true)
        .items_center()
        .min_h(56.0)
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        // `group-open:rounded-b-none`.
        .corners(if open { [r, r, 0.0, 0.0] } else { [r; 4] })
        .hover_fill(p.list_hover)
        .focus_inset(p)
        .child(copy)
        .child(icon(&aiden_icons::lucide::CHEVRON_DOWN, 16.0).color(p.text3).icon_rotation(if open {
            std::f32::consts::PI
        } else {
            0.0
        }))
        .on_press(toggle);
    // `<div className="border-t border-separator">`: CSS's 1 pt top border takes layout space
    // (`El::border_sides` does not), so reserve it as padding.
    let mut panel = col()
        .key(format!("{key}-body-{}", if open { "open" } else { "closed" }))
        .w_full()
        .pt(1.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
        .child(body);
    if !open {
        panel = panel.h(0.0).clip_rounded(0.0).opacity(0.0).inert().a11y_hidden();
    }
    card_chrome(col().key(format!("{key}-card")).mb(28.0), chrome, p).child(head).child(panel)
}

#[cfg(test)]
mod tests {
    use aiden_theme::Scheme;
    use rune::{Env, Runtime};

    use super::{Chrome, settings_disclosure};
    use crate::pal::Pal;
    use crate::typo::Type;

    #[test]
    fn settings_disclosure_chevron_uses_icon_rotation_and_toggles_cleanly() {
        let mut rt = Runtime::new(
            false,
            |open: &bool, _| {
                let p = Pal::fallback(Scheme::Dark);
                let t = Type::at(14.0, 12.0);
                settings_disclosure(
                    "disc",
                    "Advanced",
                    None,
                    None,
                    *open,
                    rune::text("Details"),
                    |s: &mut bool| *s = !*s,
                    Chrome::Settings,
                    &p,
                    &t,
                )
            },
            (400.0, 200.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        let closed_head = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("disc")).expect("head");
        assert!(!closed_head.expanded.unwrap_or(true));

        rt.update(|open, _| *open = true);
        rt.frame(0.016);
        let open_head = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("disc")).expect("head");
        assert_eq!(open_head.expanded, Some(true));
        // `.icon_rotation` rotates only the glyph without altering the disclosure header geometry.
        assert_eq!(closed_head.rect[2], open_head.rect[2]);
        assert_eq!(closed_head.rect[3], open_head.rect[3]);
    }
}
