//! Settings chrome (design.md 2.10): `FieldSet`, `Field`, `FieldRowButton`, `SettingsDisclosure`,
//! each with the `settings()` variant (`styles.css:1237-1365`).

use std::rc::Rc;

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
    let headed = !title.is_empty() || description.is_some() || extras.hint.is_some() || extras.action.is_some();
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
    let card = card_chrome(col().key(format!("{key}-card")), chrome, p).children(field_rows(rows, p));
    let set = col().key(key.to_owned()).mb(28.0);
    // A set without a title has no header row at all.
    if headed { set.child(head).child(card) } else { set.child(card) }
}

/// The fields of one card, each but the last with its hairline.
pub fn field_rows(rows: Vec<El>, p: &Pal) -> Vec<El> {
    let last = rows.len().saturating_sub(1);
    // React draws `.settings-field::after` as an absolutely positioned hairline: it adds no
    // layout, so the fields after the first keep their exact height.
    let hairline =
        || el().pin(Some(SETTINGS.row_inset), None, Some(SETTINGS.row_inset), Some(0.0)).h(1.0).fill(p.separator);
    rows.into_iter().enumerate().map(|(i, r)| if i < last { r.child(hairline()) } else { r }).collect()
}

/// The card behind a `FieldSet` and a `SettingsDisclosure`: `rounded-card bg-well`, or on
/// settings pages radius 16, the 72% popover fill and control elevation (`.settings-card`).
pub(super) fn card_chrome(card: El, chrome: Chrome, p: &Pal) -> El {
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

/// Deterministic key for a [`field`] / [`field_with`] description node (`aria-describedby`).
pub fn field_description_key(field_key: &str) -> String {
    format!("{field_key}-description")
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
    let mut label_row = row()
        .items_center()
        .gap(6.0)
        .child(text(label.to_owned()).key(format!("{key}-label")).font(t.strong_plain).color(p.text).min_w(0.0));
    if let Some(hint) = hint {
        label_row = label_row.child(hint);
    }
    let mut copy = col().min_w(0.0).child(label_row);
    let desc_key = description.map(|_| field_description_key(key));
    if let Some(d) = description {
        copy = copy.child(
            text(d.to_owned()).key(field_description_key(key)).font(t.small).color(p.text2).mt(2.0).max_w(544.0).wrap(),
        );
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
    let mut base = base.key(key.to_owned()).role("group").label(label.to_owned()).w_full();
    if let Some(dk) = desc_key {
        base = base.described_by(dk);
    }
    match (chrome, layout) {
        // `.settings-page .settings-field` applies to vertical fields too.
        (Chrome::Settings, _) => base.px(SETTINGS.row_inset).py(12.0).min_h(64.0).gap(SETTINGS.row_gap),
        // `flex flex-col gap-3 p-4`.
        (Chrome::Default, FieldLayout::Vertical) => base.padding(16.0).gap(12.0),
        (Chrome::Default, _) => base.padding(16.0).gap(20.0).min_h(48.0),
    }
}

/// What is wrong with the value of a [`field_with_error`] (`Field`'s `error`).
#[derive(Clone, Copy, Debug)]
pub struct FieldError<'a> {
    /// The text field it belongs to, or the row's own key when the row has several controls.
    pub control: &'a str,
    pub message: &'a str,
}

/// [`field_with`] with `error` under the control (`Field`'s `error`): it is read out when it
/// appears, and the row reads it before its description.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn field_with_error(
    key: &str,
    label: &str,
    hint: Option<El>,
    description: Option<&str>,
    error: Option<FieldError<'_>>,
    control: El,
    layout: FieldLayout,
    chrome: Chrome,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(FieldError { control: owner, message }) = error else {
        return field_with(key, label, hint, description, control, layout, chrome, p, t);
    };
    let shown = super::field::field_error(owner, message, p, t);
    let control = col().min_w(0.0).gap(6.0).child(control).child(shown);
    let read = description.map_or_else(|| message.to_owned(), |d| format!("{message} {d}"));
    field_with(key, label, hint, description, control, layout, chrome, p, t).description(read)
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
    r.on_press(press).press_on_return()
}

/// `FieldRowButton`'s `data-shape`.
pub const FIELD_ROW_SHAPE: &str = "flush";

/// Visual surface for [`settings_disclosure_with`] (`variant?: "card" | "inset"` in `#1139`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisclosureVariant {
    /// Standalone settings card (`mb(28.0)`, `min_h(56.0)`, `t.large_plain`).
    #[default]
    Card,
    /// Nested disclosure inside a card, dialog, or sheet (`min_h(44.0)`, `t.small`, hairline).
    Inset,
}

/// Uncontrolled disclosure state supporting `defaultOpen` and `followDefaultOpen` (`#1139`/`#1131`).
///
/// Until the person clicks (`!touched`), the fold opens automatically when `default_open` becomes
/// `true`; if `follow_default_open` is also `true`, it closes again when `default_open` clears.
/// Once toggled manually, the person's explicit choice is preserved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisclosureOpenState {
    open: Option<bool>,
    touched: bool,
}

impl DisclosureOpenState {
    /// Resolves whether the disclosure is open for this frame.
    #[must_use]
    pub const fn is_open(self, default_open: bool, follow_default_open: bool) -> bool {
        if self.touched {
            return match self.open {
                Some(v) => v,
                None => default_open,
            };
        }
        if default_open {
            true
        } else if follow_default_open {
            false
        } else {
            match self.open {
                Some(v) => v,
                None => false,
            }
        }
    }

    /// Records the effective state from a `default_open` observation (e.g. when async data loads).
    pub fn sync_default(&mut self, default_open: bool, follow_default_open: bool) {
        if !self.touched {
            if default_open {
                self.open = Some(true);
            } else if follow_default_open {
                self.open = Some(false);
            }
        }
    }

    /// Toggles the disclosure as a user interaction (marks `touched = true`).
    pub fn toggle(&mut self, default_open: bool, follow_default_open: bool) -> bool {
        let next = !self.is_open(default_open, follow_default_open);
        self.touched = true;
        self.open = Some(next);
        next
    }

    /// Explicitly sets open state (marks `touched = true`).
    pub fn set_open(&mut self, open: bool) {
        self.touched = true;
        self.open = Some(open);
    }

    /// Resets back to untouched default-following behavior.
    pub fn reset(&mut self) {
        self.touched = false;
        self.open = None;
    }
}

/// For a card that opened because of its `default_open`: records that with `record` (its state's
/// [`DisclosureOpenState::sync_default`]) once it is on screen, so the card stays open when the
/// reason clears. Give it to the card as a child while `default_open` holds.
pub fn opened_by_itself<S: 'static>(key: &str, record: impl Fn(&mut S) + 'static) -> El {
    el().key(format!("{key}-opened-by-itself"))
        .absolute(0.0, 0.0)
        .size(0.0, 0.0)
        .a11y_hidden()
        .on_mount(move |s: &mut S, _: &mut Tx| record(s))
}

/// Optional slots and variant for [`settings_disclosure_with`] (`#1139` / `#1134`).
#[derive(Default)]
pub struct SettingsDisclosureExtras {
    /// Intro copy rendered inside the expanded body above `body` (`px 16 pt 12`, secondary ink).
    pub description: Option<El>,
    /// Trailing metadata or badge shown before `action` and the chevron.
    pub trailing: Option<El>,
    /// Interactive action placed before the chevron in the summary row without toggling the fold.
    pub action: Option<El>,
    /// Card (standalone) or Inset (inside a card/dialog).
    pub variant: DisclosureVariant,
    /// Optional extra accessible text appended to the summary trigger name (e.g. trailing badge label).
    pub trailing_label: Option<String>,
}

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
    settings_disclosure_with(
        key,
        title,
        summary,
        badge,
        SettingsDisclosureExtras::default(),
        open,
        body,
        toggle,
        chrome,
        p,
        t,
    )
}

/// The header is a button that names the panel it opens (`controls`); a closed
/// panel keeps its content, out of the layout and hidden from assistive technology (`hidden`).
///
/// Extended [`settings_disclosure`] supporting `description`, `trailing`, `action`, and
/// [`DisclosureVariant::Inset`] (`#1139`, `#1134`).
#[allow(clippy::too_many_arguments, reason = "mirrors the React SettingsDisclosure props")]
pub fn settings_disclosure_with<S: 'static>(
    key: &str,
    title: &str,
    summary: Option<&str>,
    badge: Option<(&str, crate::components::text::BadgeColor)>,
    extras: SettingsDisclosureExtras,
    open: bool,
    body: El,
    toggle: impl Fn(&mut S) + 'static,
    chrome: Chrome,
    p: &Pal,
    t: &Type,
) -> El {
    let inset = extras.variant == DisclosureVariant::Inset;
    let title_font = if inset { t.small } else { t.large_plain };
    let mut title_row = row().items_center().gap(8.0).child(text(title.to_owned()).font(title_font).color(p.text));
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
    if let Some(tr_label) = extras.trailing_label.as_deref()
        && !tr_label.is_empty()
    {
        name = format!("{name} {tr_label}");
    }
    let r = match chrome {
        Chrome::Default => RADII.card,
        Chrome::Settings => SETTINGS.card_radius,
    };
    let min_h = if inset { 44.0 } else { 56.0 };
    let py = if inset { 10.0 } else { 12.0 };
    let chevron = icon(&aiden_icons::lucide::CHEVRON_DOWN, 16.0)
        .color(p.text3)
        .icon_rotation(if open { std::f32::consts::PI } else { 0.0 })
        .a11y_hidden();

    let corners = |right: bool| {
        if inset {
            return [0.0; 4];
        }
        let end = if right { r } else { 0.0 };
        if open { [r, end, 0.0, 0.0] } else { [r, end, end, r] }
    };
    // Open and closed are two keys, so opening shows the content at once instead of easing it in.
    let panel_key = format!("{key}-panel-{}", if open { "open" } else { "closed" });
    let mut trigger = row()
        .key(key.to_owned())
        .role("button")
        .label(name)
        .expanded(open)
        .controls(panel_key.clone())
        .focusable(true)
        .items_center()
        .min_h(min_h)
        .pl(16.0)
        .py(py)
        .gap(12.0)
        .focus_inset(p)
        .child(copy);
    if let Some(trailing) = extras.trailing {
        trigger = trigger.child(row().items_center().child(trailing));
    }
    let toggle = Rc::new(toggle);
    let on_trigger = toggle.clone();
    // The button toggles on Return as well as Space.
    let trigger = trigger.on_press(move |s: &mut S| on_trigger(s)).press_on_return();
    let head = if let Some(action) = extras.action {
        // The action is a control of its own beside the button, never inside it. The rest of the
        // header still toggles (`after:absolute after:inset-0` on the button).
        row()
            .key(format!("{key}-header"))
            .w_full()
            .items_center()
            .gap(12.0)
            .pr(16.0)
            .corners(corners(true))
            .hover_fill(p.list_hover)
            .on_press(move |s: &mut S| toggle(s))
            .role("presentation")
            .focusable(false)
            .child(trigger.grow(1.0).min_w(0.0).corners(corners(false)))
            .child(row().items_center().child(action))
            .child(chevron)
    } else {
        trigger.pr(16.0).corners(corners(true)).hover_fill(p.list_hover).child(chevron)
    };

    let mut content = col().w_full();
    if let Some(desc) = extras.description {
        content = content.child(row().items_center().gap(6.0).px(16.0).pt(12.0).child(desc));
    }
    content = content.child(body);

    // `<div className="border-t border-separator">`: CSS's 1 pt top border takes layout space
    // (`El::border_sides` does not), so reserve it as padding while open; closed panels keep 0
    // padding so Taffy border-box layout resolves `.h(0.0)` to exact 0 pt instead of 1 pt.
    let panel = if open {
        let panel = col().key(panel_key).w_full().pt(1.0);
        if inset {
            panel.child(el().pin(Some(16.0), Some(0.0), Some(16.0), None).h(1.0).fill(p.separator)).child(content)
        } else {
            panel.border_sides([1.0, 0.0, 0.0, 0.0], p.separator).child(content)
        }
    } else {
        col().key(panel_key).w_full().h(0.0).clip_rounded(0.0).opacity(0.0).inert().a11y_hidden().child(content)
    };

    if inset {
        col().key(format!("{key}-card")).w_full().child(head).child(panel)
    } else {
        card_chrome(col().key(format!("{key}-card")).mb(28.0), chrome, p).child(head).child(panel)
    }
}

#[cfg(test)]
mod tests {
    use aiden_theme::Scheme;
    use rune::{Env, Runtime};

    use super::{
        Chrome, DisclosureOpenState, DisclosureVariant, SettingsDisclosureExtras, settings_disclosure,
        settings_disclosure_with,
    };
    use crate::components::button::{Button, Size, Variant};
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

    #[test]
    fn disclosure_open_state_follows_default_until_toggled() {
        let mut state = DisclosureOpenState::default();
        assert!(!state.is_open(false, false));
        assert!(state.is_open(true, false));
        state.sync_default(true, false);
        // Without follow_default_open, clearing default_open stays open.
        assert!(state.is_open(false, false));
        // With follow_default_open, clearing default_open closes while untouched.
        assert!(!state.is_open(false, true));
        // User toggle locks the state regardless of default_open.
        assert!(!state.toggle(true, true));
        assert!(!state.is_open(true, true));
    }

    #[test]
    fn settings_disclosure_action_button_fires_without_toggling_fold() {
        #[derive(Default)]
        struct State {
            open: bool,
            actions: usize,
        }
        let mut h = aiden_rune_test::Harness::mount(
            State::default(),
            |s: &State, _| {
                let p = Pal::fallback(Scheme::Dark);
                let t = Type::at(14.0, 12.0);
                let action = Button::new("add-rule", "Add rule")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|s: &mut State, _| s.actions += 1)
                    .build(&p, &t);
                settings_disclosure_with(
                    "rules-fold",
                    "Rules",
                    Some("No saved rules"),
                    None,
                    SettingsDisclosureExtras {
                        action: Some(action),
                        description: Some(rune::text("Rules run in order.").font(t.small).color(p.text2)),
                        variant: DisclosureVariant::Card,
                        ..Default::default()
                    },
                    s.open,
                    rune::text("Body"),
                    |s: &mut State| s.open = !s.open,
                    Chrome::Settings,
                    &p,
                    &t,
                )
            },
            (500.0, 240.0),
            true,
        );
        assert_eq!(h.by_key("rules-fold").expect("trigger").info.expanded, Some(false));
        h.click("add-rule");
        assert_eq!(h.state().actions, 1);
        assert!(!h.state().open, "clicking header action must not toggle the fold");
        h.click("rules-fold");
        assert!(h.state().open);
        assert_eq!(h.by_key("rules-fold").expect("trigger").info.expanded, Some(true));
    }

    /// The header names the panel it opens, the rest of the header toggles too, and a closed fold
    /// keeps its content where neither the pointer, the keys nor assistive technology reach it.
    #[test]
    fn a_fold_names_its_panel_and_hides_what_it_keeps_mounted_while_closed() {
        let mut h = aiden_rune_test::Harness::mount(
            false,
            |open: &bool, _| {
                let p = Pal::fallback(Scheme::Dark);
                let t = Type::at(14.0, 12.0);
                let action = Button::new("add-rule", "Add rule").on_press(|_: &mut bool, _| {}).build(&p, &t);
                settings_disclosure_with(
                    "fold",
                    "Rules",
                    None,
                    None,
                    SettingsDisclosureExtras { action: Some(action), ..Default::default() },
                    *open,
                    Button::new("inside", "Inside").on_press(|_: &mut bool, _| {}).build(&p, &t),
                    |s: &mut bool| *s = !*s,
                    Chrome::Settings,
                    &p,
                    &t,
                )
            },
            (500.0, 240.0),
            true,
        );
        let spoken = |h: &aiden_rune_test::Harness<bool>, name: &str| h.a11y().to_string().contains(name);
        let mounted = h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.ends_with("inside")));
        assert!(mounted, "the content stays mounted");
        assert!(!spoken(&h, "Inside"), "but is not read while closed");
        h.press("Tab");
        h.press("Tab");
        h.press("Tab");
        assert_ne!(h.focused().as_deref(), Some("inside"));

        // Beside the action, on the chevron.
        let header = h.by_key("fold-header").expect("header").info.rect;
        h.click_at(header[0] + header[2] - 20.0, header[1] + header[3] / 2.0);
        h.settle();
        assert!(*h.state());
        assert!(spoken(&h, "Inside"));
        assert!(h.a11y().to_string().contains(r#""controls":["fold-panel-open"]"#), "{}", h.a11y());
    }

    #[test]
    fn opening_settings_disclosure_pushes_following_sibling_down_without_overlap() {
        let mut h = aiden_rune_test::Harness::mount(
            false,
            |open: &bool, _| {
                let p = Pal::fallback(Scheme::Dark);
                let t = Type::at(14.0, 12.0);
                rune::col()
                    .w_full()
                    .child(settings_disclosure(
                        "first",
                        "First",
                        Some("Summary"),
                        None,
                        *open,
                        rune::col().w_full().min_h(64.0).child(rune::text("First body").key("first-body")),
                        |s: &mut bool| *s = !*s,
                        Chrome::Settings,
                        &p,
                        &t,
                    ))
                    .child(settings_disclosure(
                        "second",
                        "Second",
                        Some("Summary"),
                        None,
                        false,
                        rune::text("Second body"),
                        |_s: &mut bool| {},
                        Chrome::Settings,
                        &p,
                        &t,
                    ))
            },
            (500.0, 400.0),
            false,
        );
        let second_closed_y = h.by_key("second-card").expect("second card").info.rect[1];
        h.click("first");
        h.settle();
        assert!(*h.state());
        let first_card = h.by_key("first-card").expect("first card").info.rect;
        let first_body = h.by_key("first-panel-open").expect("first body panel").info.rect;
        let second_open_y = h.by_key("second-card").expect("second card").info.rect[1];
        assert!(
            second_open_y > second_closed_y + 50.0,
            "second card must move down when first opens: closed_y={second_closed_y}, open_y={second_open_y}, card={first_card:?}"
        );
        assert!(
            second_open_y >= first_body[1] + first_body[3],
            "second card must not overlap first body: second_y={second_open_y}, body={first_body:?}, card={first_card:?}"
        );
    }
}
