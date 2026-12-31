//! Text entry (design.md 2.10): `Input`/`Textarea` (h 32, radius control, 1 px `border-field`,
//! fill `input`; focus deepens the fill to `control`, never a ring or border change),
//! `TextEntryShell` (focus-within fill `control-active`, no border), `ListSearchField` and
//! `SelectTrigger`.

use aiden_theme::generated::RADII;
use rune::{Align, El, HasPopup, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};

use super::DISABLED_OPACITY;
use crate::focus::FocusExt;
use crate::pal::Pal;
use crate::shape::ShapeExt;
use crate::typo::Type;

/// The least width of a text field. Rune measures an empty one as 0 wide, and a field with no width
/// can't be clicked or focused, so a row that shrinks to fit its field would lose it.
pub const MIN_FIELD_W: f32 = 4.0;

/// `value` with all of it selected, for the field a dialog opens on: Radix's FocusScope selects
/// the first field's text, so typing replaces it (`focusFirst(..., { select: true })`).
pub fn selected_text(value: &str) -> TextEdit {
    let mut edit = TextEdit::new(value);
    edit.set_selection(0, value.len());
    edit
}

/// A text field's focus: whether it holds focus now and how to record changes. Text entry never
/// draws a ring; focus deepens the field's fill instead.
pub struct Focus<S> {
    pub focused: bool,
    pub set: fn(&mut S, bool),
}

impl<S: 'static> Focus<S> {
    /// Attaches the focus listener and turns the ring off.
    pub fn attach(&self, field: El) -> El {
        let set = self.set;
        field.no_focus_ring().on_focus_change(move |s: &mut S, on: bool, _tx: &mut rune::Tx| set(s, on))
    }
}

/// The key of the text that says what is wrong with the text field `key`, or how its last save went.
/// [`input`] and [`textarea`] name it, so whatever text has this key is read with the field.
pub fn field_error_key(key: &str) -> String {
    format!("{key}-error")
}

/// What is wrong with the text field `key`: small red text that is read out when it appears
/// (`role="alert"`) and again with the field.
pub fn field_error(key: &str, message: impl Into<String>, p: &Pal, t: &Type) -> El {
    text(message.into())
        .key(field_error_key(key))
        .role("alert")
        .font(t.small)
        .color(p.status(crate::pal::Tone::Red).ink)
        .wrap()
}

/// `px-3` inside a 1 px border: a CSS border takes its own room, Rune's `border` does not.
const FIELD_PX: f32 = 13.0;

/// The `Input` hover border: text-primary at α .30.
pub fn hover_border(p: &Pal) -> rune::Color {
    p.text.alpha(p.text.a * 0.3)
}

/// `Input`.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn input<S: 'static>(
    key: &str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut S) -> &mut TextEdit,
    placeholder: &str,
    flags: (bool, bool),
    focus: Focus<S>,
    p: &Pal,
    t: &Type,
) -> El {
    input_submitting(key, label, edit, access, placeholder, flags, focus, None, p, t)
}

/// NOTE S-final2: [`input`] whose Enter runs `submit` (a dialog's `submitOnEnter`).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn input_submitting<S: 'static>(
    key: &str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut S) -> &mut TextEdit,
    placeholder: &str,
    (invalid, disabled): (bool, bool),
    focus: Focus<S>,
    submit: Option<fn(&mut S, &mut rune::Tx)>,
    p: &Pal,
    t: &Type,
) -> El {
    input_aligned(
        &field_error_key(key),
        key,
        label,
        edit,
        access,
        placeholder,
        (invalid, disabled),
        focus,
        submit,
        Align::Start,
        p,
        t,
    )
}

/// [`input_submitting`] read with the element `described_by` instead of an error of its own: a hint,
/// or an error it shares with the field beside it.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn input_described<S: 'static>(
    described_by: &str,
    key: &str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut S) -> &mut TextEdit,
    placeholder: &str,
    flags: (bool, bool),
    focus: Focus<S>,
    submit: Option<fn(&mut S, &mut rune::Tx)>,
    p: &Pal,
    t: &Type,
) -> El {
    input_aligned(described_by, key, label, edit, access, placeholder, flags, focus, submit, Align::Start, p, t)
}

/// [`input_submitting`] with its words in the middle (`<Input className="text-center">`).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn input_centred<S: 'static>(
    key: &str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut S) -> &mut TextEdit,
    placeholder: &str,
    (invalid, disabled): (bool, bool),
    focus: Focus<S>,
    submit: Option<fn(&mut S, &mut rune::Tx)>,
    p: &Pal,
    t: &Type,
) -> El {
    input_aligned(
        &field_error_key(key),
        key,
        label,
        edit,
        access,
        placeholder,
        (invalid, disabled),
        focus,
        submit,
        Align::Center,
        p,
        t,
    )
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn input_aligned<S: 'static>(
    described_by: &str,
    key: &str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut S) -> &mut TextEdit,
    placeholder: &str,
    (invalid, disabled): (bool, bool),
    focus: Focus<S>,
    submit: Option<fn(&mut S, &mut rune::Tx)>,
    align: Align,
    p: &Pal,
    t: &Type,
) -> El {
    let fill = if focus.focused {
        p.control
    } else if invalid {
        p.status(crate::pal::Tone::Red).surface
    } else {
        p.input
    };
    let field = focus
        .attach(text_input(edit, t.button))
        .key(key.to_owned())
        .label(label.to_owned())
        .single_line()
        .align(align)
        .placeholder(placeholder.to_owned(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .min_w(MIN_FIELD_W)
        .described_by(described_by.to_owned())
        .on_edit(access);
    let field = if invalid { field.invalid(true) } else { field };
    let field = match submit {
        Some(submit) if !disabled => field.on_submit(move |s: &mut S, tx: &mut rune::Tx| submit(s, tx)),
        _ => field,
    };
    let mut shell = row()
        .key(format!("{key}-shell"))
        .items_center()
        .h(32.0)
        .px(FIELD_PX)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(fill)
        .focus_within_flat()
        .child(field);
    if disabled {
        shell = shell.opacity(DISABLED_OPACITY).disabled(true);
    }
    shell
}

/// [`input`] with handlers of its own: `on_key` sees a key such as Enter, Escape or an arrow before
/// the field does.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn input_with<S: 'static>(
    key: &str,
    label: &str,
    role: Option<&'static str>,
    edit: &TextEdit,
    placeholder: &str,
    focused: bool,
    disabled: bool,
    access: impl Fn(&mut S) -> &mut TextEdit + 'static,
    on_focus: impl Fn(&mut S, bool, &mut Tx) + 'static,
    on_key: impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let fill = if focused { p.control } else { p.input };
    let mut field = text_input(edit, t.button)
        .key(key.to_owned())
        .label(label.to_owned())
        .single_line()
        .placeholder(placeholder.to_owned(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .no_focus_ring()
        .on_focus_change(on_focus)
        .on_key_preview(on_key)
        .on_edit(access);
    if let Some(r) = role {
        field = field.role(r);
    }
    let mut shell = row()
        .key(format!("{key}-shell"))
        .items_center()
        .h(32.0)
        .px(FIELD_PX)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(fill)
        .child(field);
    if disabled {
        shell = shell.opacity(DISABLED_OPACITY).disabled(true);
    }
    shell
}

/// `Textarea` density (`density="compact"` → `min-h-7`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Density {
    #[default]
    Default,
    Compact,
}

/// `Textarea`: as `Input` (placeholder secondary, focus → `control` fill, `aria-invalid` → red
/// surface, disabled .45; Enter starts a line), `min-h 64` (compact 28), px 12 py 8, grows; spellcheck on (D28).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn textarea<S: 'static>(
    key: &str,
    label: &str,
    edit: &TextEdit,
    access: fn(&mut S) -> &mut TextEdit,
    placeholder: &str,
    (invalid, disabled): (bool, bool),
    density: Density,
    focus: Focus<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let fill = if focus.focused {
        p.control
    } else if invalid {
        p.status(crate::pal::Tone::Red).surface
    } else {
        p.input
    };
    let field = focus
        .attach(text_input(edit, t.button))
        .key(key.to_owned())
        .label(label.to_owned())
        .placeholder(placeholder.to_owned(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .spellcheck(true)
        // Without this Rune gives a plain Return to the window's default button.
        .return_inserts_newline(true)
        .grow(1.0)
        .min_w(MIN_FIELD_W)
        .described_by(field_error_key(key))
        .on_edit(access);
    let field = if invalid { field.invalid(true) } else { field };
    let mut shell = row()
        .key(format!("{key}-shell"))
        .min_h(if density == Density::Compact { 28.0 } else { 64.0 })
        .px(FIELD_PX)
        .py(9.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(fill)
        .focus_within_flat()
        .child(field);
    if disabled {
        shell = shell.opacity(DISABLED_OPACITY).disabled(true);
    }
    shell
}

/// The box of a multi-line `field`, to give a `max_h`: it grows with its text up to there and then
/// scrolls with the caret in view, as a `<textarea>` with `max-height` does. A field with a bare
/// `max_h` draws its later lines below its own box.
pub fn scrolling_field(key: &str, field: El) -> El {
    col().key(key.to_owned()).w_full().scroll(ScrollSpec::default()).child(field.w_full())
}

/// `TextEntryShell`: a wrapper whose focus-within fill is `control-active`, with no border and no
/// ring (search and shortcut wrappers).
pub fn text_entry_shell(key: &str, child: El, focused: bool, p: &Pal) -> El {
    row()
        .key(key.to_owned())
        .items_center()
        .radius(RADII.control)
        .fill(if focused { p.control_active } else { p.input })
        .child(child)
}

/// `ListSearchField`.
pub struct ListSearch<'a, S> {
    pub key: &'a str,
    /// `skills` → “Search skills”.
    pub noun: &'a str,
    /// `placeholder` (default “Search”).
    pub placeholder: Option<&'a str>,
    /// `ariaLabel` (default “Search <noun>”).
    pub aria_label: Option<&'a str>,
    pub edit: &'a TextEdit,
    pub access: fn(&mut S) -> &mut TextEdit,
    pub full_width: bool,
    pub clearable: bool,
    pub clear_label: Option<&'a str>,
    pub focus: Focus<S>,
}

impl<S: 'static> ListSearch<'_, S> {
    /// The input's key.
    pub fn input_key(&self) -> String {
        format!("{}-input", self.key)
    }

    /// The clear button's key.
    pub fn clear_key(&self) -> String {
        format!("{}-clear", self.key)
    }

    /// Builds: `min-h 32 radius control fill input px 10 py 4 gap 8`, Search 16 tertiary, width 192
    /// or full; focus-within → control fill; clear button returns focus to the input.
    pub fn build(self, p: &Pal, t: &Type) -> El {
        self.shell(false, None, p, t)
    }

    /// Like [`Self::build`], as the combobox of a list of results (`inputRole="combobox"`): it is
    /// expanded and names its listbox only while `listbox` (its key and active option) shows.
    pub fn build_combobox(self, listbox: Option<(&str, Option<&str>)>, p: &Pal, t: &Type) -> El {
        self.shell(true, listbox, p, t)
    }

    fn shell(self, combobox: bool, listbox: Option<(&str, Option<&str>)>, p: &Pal, t: &Type) -> El {
        let input_key = self.input_key();
        let clear_key = self.clear_key();
        let fill = if self.focus.focused { p.control } else { p.input };
        // Chromium's single-line input never makes the 32 px row taller, not even at text size 18
        // (`parity/reference/design/list-search`).
        let font = t.button.lh(t.button.line_height.min(24.0));
        let mut field = self
            .focus
            .attach(text_input(self.edit, font))
            .key(input_key.clone())
            .role(if combobox { "combobox" } else { "searchbox" })
            .label(self.aria_label.map_or_else(|| format!("Search {}", self.noun), str::to_owned))
            .single_line()
            .placeholder(self.placeholder.unwrap_or("Search").to_owned(), p.text2)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .min_w(MIN_FIELD_W)
            .on_edit(self.access);
        if combobox {
            field = field.auto_complete(rune::AutoComplete::List).expanded(listbox.is_some());
        }
        if let Some((listbox_key, active_option)) = listbox {
            field = field.controls(listbox_key.to_owned());
            if let Some(active) = active_option {
                field = field.active_descendant(active.to_owned());
            }
        }
        let mut shell = row()
            .key(self.key.to_owned())
            .items_center()
            .min_h(32.0)
            .radius(RADII.control)
            .fill(fill)
            .px(10.0)
            .py(4.0)
            .gap(8.0)
            .child(icon(&aiden_icons::lucide::SEARCH, 16.0).color(p.text3))
            .child(field);
        shell = if self.full_width { shell.w_full() } else { shell.w(192.0) };
        if self.clearable && !self.edit.text.is_empty() {
            let access = self.access;
            let label = self.clear_label.map_or_else(|| format!("Clear {} search", self.noun), str::to_owned);
            shell = shell.child(
                el().key(clear_key)
                    .role("button")
                    .label(label)
                    .focusable(true)
                    .size(20.0, 20.0)
                    .items_center()
                    .justify_center()
                    // `data-shape="circle" rounded-pill hover:bg-control-hover hover:text-primary`.
                    .circle()
                    .hover_fill(p.control_hover)
                    .hover_group_pointer()
                    .focus_default(p)
                    .child(icon(&aiden_icons::lucide::X, 14.0).color(p.text3).group_color(p.text))
                    .on_press(move |s: &mut S, tx: &mut rune::Tx| {
                        access(s).clear();
                        tx.focus(input_key.clone(), false);
                    })
                    .press_on_return(),
            );
        }
        shell
    }
}

/// `SelectTrigger` size (`size="small"`: `min-h-7 px-2 py-0.5`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectSize {
    #[default]
    Default,
    Small,
}

/// `SelectTrigger`: a combobox chip (`min-h 32 py 4 px 12`, small `min-h 28 py 2 px 8`), chevron
/// 16 tertiary, focus → `control` fill, disabled .45. It is a `<button>`, so the global button
/// rule draws the 16 pt squircle over `rounded-control`/`rounded-menu`.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn select_trigger<S: 'static>(
    key: &str,
    label: &str,
    value: &str,
    open: bool,
    (size, disabled): (SelectSize, bool),
    toggle: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    select_trigger_with_mark(None, (key, label, value), open, (size, disabled), toggle, p, t)
}

/// [`select_trigger`] whose value shows a mark before its words, as a provider's or a model's
/// choice does (`inline-flex min-w-0 items-center gap-2`).
pub fn select_trigger_with_mark<S: 'static>(
    mark: Option<El>,
    (key, label, value): (&str, &str, &str),
    open: bool,
    (size, disabled): (SelectSize, bool),
    toggle: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    // `px-3`/`px-2` inside the 1 px border, as [`FIELD_PX`].
    let (min_h, py, px) = match size {
        SelectSize::Default => (32.0, 4.0, FIELD_PX),
        SelectSize::Small => (28.0, 2.0, 9.0),
    };
    let trigger = row()
        .key(key.to_owned())
        .role("combobox")
        .label(label.to_owned())
        .has_popup(HasPopup::Listbox)
        .expanded(open)
        .focusable(!disabled)
        .items_center()
        .justify_between()
        .gap(8.0)
        .min_h(min_h)
        .py(py)
        .px(px)
        .button_shape()
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(p.input)
        .focus_fill(p.control)
        .focus_default(p)
        .children(mark.map(El::a11y_hidden))
        .child(text(value.to_owned()).font(t.regular).color(p.text).truncate().grow(1.0).min_w(0.0))
        .child(icon(&aiden_icons::lucide::CHEVRON_DOWN, 16.0).color(p.text3));
    if disabled { trigger.opacity(DISABLED_OPACITY).disabled(true) } else { trigger.on_press(toggle).press_on_return() }
}
