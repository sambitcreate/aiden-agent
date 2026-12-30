//! The rows of the Bot panel's pages (`FieldSet`, `Field` and `ChevronRow` as `bot-advanced.tsx`
//! draws them). The panel is narrower than 540 px, so `settings.css` lays a field's label over its
//! control; only a switch stays beside its label.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::radio_dot;
use aiden_ui::components::field::{SelectSize, hover_border, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog_footer, menu, menu_trigger,
};
use aiden_ui::components::settings::{
    Chrome, FieldLayout, FieldSetHead, field, field_description_key, field_rows, field_set_with, settings_card_fill,
};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{Align, El, Side, Tx, col, el, icon, row, text};

/// What a page draws with.
#[derive(Clone, Copy)]
pub struct PanelLook<'a> {
    pub m: &'a Motion,
    pub p: &'a Pal,
    pub t: &'a Type,
}

/// A titled card of rows.
pub(crate) fn group(key: &str, title: &str, action: Option<El>, rows: Vec<El>, p: &Pal, t: &Type) -> El {
    let head = FieldSetHead { hint: None, action };
    field_set_with(key, title, head, None, rows, Chrome::Settings, p, t)
}

/// A card of rows with no title.
pub(crate) fn card(key: &str, rows: Vec<El>, p: &Pal) -> El {
    let card = col().key(key.to_owned()).w_full().mb(28.0).radius(SETTINGS.card_radius).fill(settings_card_fill(p));
    p.apply_shadows(card, p.elevation.control).children(field_rows(rows, p))
}

/// A label and its description over nothing, or beside a switch or another small control.
pub(crate) fn beside(key: &str, label: &str, description: Option<&str>, control: El, p: &Pal, t: &Type) -> El {
    field(key, label, description, control, FieldLayout::Trailing, Chrome::Settings, p, t)
}

fn over(key: &str, label: &str, description: Option<&str>, ink: rune::Color, p: &Pal, t: &Type) -> El {
    let mut copy = col().w_full().min_w(0.0);
    if !label.is_empty() {
        copy = copy.child(text(label.to_owned()).key(format!("{key}-label")).font(t.strong_plain).color(p.text).wrap());
    }
    if let Some(description) = description {
        let line = text(description.to_owned()).key(field_description_key(key)).font(t.small).color(ink).wrap();
        copy = copy.child(if label.is_empty() { line } else { line.mt(2.0) });
    }
    let mut field = col()
        .key(key.to_owned())
        .role("group")
        .label(label.to_owned())
        .w_full()
        .min_w(0.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(8.0)
        .justify_center();
    if !label.is_empty() || description.is_some() {
        field = field.child(copy);
    }
    if description.is_some() {
        field = field.described_by(field_description_key(key));
    }
    field
}

/// A label over a small control at the right edge.
pub(crate) fn stacked(key: &str, label: &str, description: Option<&str>, control: El, p: &Pal, t: &Type) -> El {
    over(key, label, description, p.text2, p, t).child(row().w_full().min_w(0.0).justify_end().child(control))
}

/// A label over a control as wide as the card.
pub(crate) fn filled(key: &str, label: &str, description: Option<&str>, control: El, p: &Pal, t: &Type) -> El {
    over(key, label, description, p.text2, p, t).child(control.w_full().min_w(0.0))
}

/// Words alone.
pub(crate) fn words(key: &str, label: &str, description: Option<&str>, p: &Pal, t: &Type) -> El {
    over(key, label, description, p.text2, p, t)
}

/// What a [`chevron_row`] shows besides its label.
#[derive(Default)]
pub(crate) struct RowExtras<'a> {
    pub icon: Option<El>,
    pub description: Option<&'a str>,
    /// A quiet value before the chevron.
    pub value: Option<&'a str>,
}

/// `ChevronRow` (`bot-advanced.tsx:570-618`): a row that opens something. It is named by its label;
/// the value, else the description, describes it.
pub(crate) fn chevron_row<S: 'static>(
    key: &str,
    label: &str,
    extras: RowExtras<'_>,
    press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let described = field_description_key(key);
    let mut copy =
        col().grow(1.0).min_w(0.0).child(text(label.to_owned()).font(t.strong).color(p.text).truncate().a11y_hidden());
    if let Some(description) = extras.description {
        let mut line = text(description.to_owned()).font(t.small).color(p.text2).mt(2.0).truncate();
        if extras.value.is_none() {
            line = line.key(described.clone());
        }
        copy = copy.child(line);
    }
    let mut line = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .items_center()
        .min_h(64.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .gap(SETTINGS.row_gap)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_inset(p);
    if extras.description.is_some() || extras.value.is_some() {
        line = line.described_by(described.clone());
    }
    if let Some(glyph) = extras.icon {
        line = line.child(glyph.color(p.text2).a11y_hidden());
    }
    line = line.child(copy);
    if let Some(value) = extras.value {
        line = line.child(text(value.to_owned()).key(described).font(t.small).color(p.text2));
    }
    line.child(icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden()).on_press(press).press_on_return()
}

/// `Input` and `Textarea` around a text field that keeps its own key, name and handlers.
pub(crate) fn entry(field: El, lines: f32, p: &Pal, t: &Type) -> El {
    let field = field.color(p.text).grow(1.0).min_w(0.0).focus_text_entry(p.control);
    let tall = lines > 1.0;
    let shell = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .min_h(if tall { lines * t.regular.line_height + 18.0 } else { 32.0 })
        .px(13.0)
        .py(if tall { 9.0 } else { 0.0 })
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(p.input)
        .focus_within_flat();
    if tall { shell.items_start().child(field) } else { shell.child(field) }
}

/// The one list of choices that is open on a page, and the row lit in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelSelect {
    open: Option<String>,
    lit: Option<usize>,
}

impl PanelSelect {
    pub fn is_open(&self, key: &str) -> bool {
        self.open.as_deref() == Some(key)
    }

    /// Whether any list of the panel is open.
    pub const fn any_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    fn toggle(&mut self, key: &str) {
        let open = !self.is_open(key);
        *self = Self { open: open.then(|| key.to_owned()), lit: None };
    }
}

/// Where a page keeps its [`PanelSelect`].
pub type SelectAccess<'a, S> = (&'a PanelSelect, fn(&mut S) -> &mut PanelSelect);

/// One `Select`.
#[derive(Default)]
pub(crate) struct SelectField<'a> {
    pub key: &'a str,
    pub label: &'a str,
    /// The chosen id.
    pub value: &'a str,
    /// (id, label).
    pub choices: Vec<(String, String)>,
    /// The ids that are listed but can't be chosen.
    pub unavailable: Vec<String>,
    /// Shown while nothing is chosen.
    pub placeholder: &'a str,
    pub small: bool,
    pub disabled: bool,
}

/// Hears the id that was chosen.
type Pick<S> = Rc<dyn Fn(&mut S, &str)>;

/// `Select` with `SelectTrigger`. A choice's key is `<key>-list-<id>`.
pub(crate) fn select<S: 'static>(
    field: SelectField<'_>,
    (state, access): SelectAccess<'_, S>,
    pick: Pick<S>,
    PanelLook { m, p, t }: PanelLook<'_>,
) -> El {
    let SelectField { key, label, value, choices, unavailable, placeholder, small, disabled } = field;
    let shown = choices.iter().find(|(id, _)| id == value).map_or(placeholder, |(_, name)| name.as_str());
    let open = state.is_open(key) && !disabled;
    let size = if small { SelectSize::Small } else { SelectSize::Default };
    let own = key.to_owned();
    let trigger =
        select_trigger(key, label, shown, open, (size, disabled), move |s: &mut S| access(s).toggle(&own), p, t);
    let mut control = row().min_w(0.0).child(trigger.grow(1.0).min_w(0.0));
    if open {
        let entries: Vec<MenuEntry> = choices
            .iter()
            .map(|(id, name)| {
                let mut item = MenuItem::new(id, name);
                item.disabled = unavailable.contains(id);
                MenuEntry::Option { item, checked: id == value }
            })
            .collect();
        let list = menu(
            &format!("{key}-list"),
            key,
            &entries,
            state.lit,
            MenuHandlers {
                select: Rc::new(move |s: &mut S, id: &str, _: &mut Tx| {
                    access(s).close();
                    pick(s, id);
                }),
                highlight: Rc::new(move |s: &mut S, row| access(s).lit = row),
                dismiss: Box::new(move |s: &mut S, _: &mut Tx| access(s).close()),
            },
            m,
            p,
            t,
        );
        control = control.child(list.label(label.to_owned()));
    }
    control
}

/// A row's "…" button and its menu. A choice's key is `<key>-list-<id>`.
pub(crate) fn options_menu<S: 'static>(
    key: &str,
    label: &str,
    items: Vec<MenuItem>,
    (state, access): SelectAccess<'_, S>,
    pick: Pick<S>,
    PanelLook { m, p, t }: PanelLook<'_>,
) -> El {
    let open = state.is_open(key);
    let own = key.to_owned();
    let trigger = Button::new(key, label)
        .icon(&lucide::ELLIPSIS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Transparent)
        .on_press(move |s: &mut S, _tx| access(s).toggle(&own))
        .build(p, t);
    let control = row().child(menu_trigger(trigger, open));
    if !open {
        return control;
    }
    let entries: Vec<MenuEntry> = items.into_iter().map(MenuEntry::Item).collect();
    let list = menu(
        &format!("{key}-list"),
        key,
        &entries,
        state.lit,
        MenuHandlers {
            select: Rc::new(move |s: &mut S, id: &str, _: &mut Tx| {
                access(s).close();
                pick(s, id);
            }),
            highlight: Rc::new(move |s: &mut S, row| access(s).lit = row),
            dismiss: Box::new(move |s: &mut S, _: &mut Tx| access(s).close()),
        },
        m,
        p,
        t,
    );
    control.child(list.anchored(key.to_owned(), Side::Bottom, Align::End, 6.0))
}

/// A `RadioGroupItem` with its `Label`.
pub(crate) fn radio<S: 'static>(
    key: &str,
    label: &str,
    checked: bool,
    pick: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    row()
        .key(key.to_owned())
        .role("radio")
        .label(label.to_owned())
        .checked(checked)
        .focusable(true)
        .focus_selected(checked)
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(radio_dot(checked, p).a11y_hidden())
        .child(text(label.to_owned()).font(t.regular).color(p.text).wrap().min_w(0.0).a11y_hidden())
        .on_press(move |s: &mut S| pick(s))
}

/// Two quiet bars where rows will be (`role="status"`).
pub(crate) fn loading_row(key: &str, label: &str, p: &Pal) -> El {
    let bar = |w: f32, h: f32| pulsing(el().w(w).max_w(w).h(h).radius(RADII.pill).fill(p.control));
    col()
        .key(key.to_owned())
        .role("status")
        .label(label.to_owned())
        .w_full()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .gap(8.0)
        .child(bar(144.0, 12.0))
        .child(bar(192.0, 10.0))
}

/// A `Callout` of small words: red ones are an alert, the others a status.
pub(crate) fn notice(key: &str, words: impl Into<String>, red: bool, p: &Pal, t: &Type) -> El {
    let (role, fill, ink) = if red {
        let red = p.status(Tone::Red);
        ("alert", red.surface, red.ink)
    } else {
        ("status", p.well, p.text2)
    };
    col()
        .key(key.to_owned())
        .role(role)
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .radius(RADII.card)
        .fill(fill)
        .child(text(words.into()).font(t.small).color(ink).wrap())
}

/// A red `Callout` with what went wrong and a button after it.
pub(crate) fn failure(key: &str, words: impl Into<String>, button: El, p: &Pal, t: &Type) -> El {
    let red = p.status(Tone::Red);
    row()
        .key(key.to_owned())
        .role("alert")
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .padding(12.0)
        .radius(RADII.card)
        .fill(red.surface)
        .child(text(words.into()).font(t.small).color(red.ink).wrap().grow(1.0).w(0.0).min_w(0.0))
        .child(button)
}

/// One question over the window (`AlertDialog` with a red confirmation).
pub(crate) struct Ask<'a> {
    pub key: &'a str,
    /// The buttons are `<buttons>-cancel` and `<buttons>-confirm`.
    pub buttons: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub confirm: &'a str,
    pub destructive: bool,
    pub busy: bool,
    /// The control that gets focus back.
    pub opener: Option<String>,
    pub viewport: (f32, f32),
}

/// Draws `question`; Escape and Cancel both mean `on_cancel`.
pub(crate) fn ask<S: 'static>(
    question: Ask<'_>,
    on_cancel: impl Fn(&mut S) + 'static,
    on_confirm: impl Fn(&mut S) + 'static,
    look: PanelLook<'_>,
) -> El {
    ask_about(question, None, on_cancel, on_confirm, look)
}

/// [`ask`] with what it is about under the description.
pub(crate) fn ask_about<S: 'static>(
    ask: Ask<'_>,
    about: Option<El>,
    on_cancel: impl Fn(&mut S) + 'static,
    on_confirm: impl Fn(&mut S) + 'static,
    PanelLook { m, p, t }: PanelLook<'_>,
) -> El {
    let mut state = DialogState::new();
    state.busy = ask.busy;
    state.opener = ask.opener;
    let on_cancel = Rc::new(on_cancel);
    let dismiss = on_cancel.clone();
    let actions = DialogActions {
        key: ask.buttons,
        cancel_label: Some("Cancel"),
        confirm_label: Some(ask.confirm),
        confirm_hidden: false,
        confirm_disabled: ask.busy,
        confirm_destructive: ask.destructive,
        on_cancel: Box::new(move |s: &mut S, _: &mut Tx| on_cancel(s)),
        on_confirm: Box::new(move |s: &mut S, _: &mut Tx| on_confirm(s)),
    };
    let footer = dialog_footer(actions, &state, p, t);
    let frame = AlertFrame {
        key: ask.key,
        title: ask.title,
        description: Some(ask.description),
        layer: DialogLayer::Modal,
        viewport: ask.viewport,
    };
    alert_dialog(frame, &state, about, footer, move |s: &mut S, _: &mut Tx| dismiss(s), m, p, t)
}
