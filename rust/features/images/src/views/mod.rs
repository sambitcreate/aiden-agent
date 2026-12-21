//! What the Images pages draw.

pub mod canvas;
pub mod consent;
pub mod editor;
pub mod history;
pub mod home;
pub mod library;
pub mod marks;
pub mod menu;
pub mod nodes;
pub mod picture;
pub mod run_panel;
pub mod viewer;
pub mod workflow_grid;

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text, text_input};
use time::OffsetDateTime;

use crate::host::{Ctx, ImagesHost, Look, act, on};
use crate::state::ImagesUi;

/// The Images page that is open. Its menus and dialogs are [`overlays`].
pub fn view<H: ImagesHost>(h: &H) -> El {
    let ui = h.images();
    let page = match (&ui.editor, &ui.home) {
        (Some(editor), _) => editor::view(h, editor),
        (None, Some(home)) => home::view(h, home),
        (None, None) => el(),
    };
    col().key("images").w_full().h_full().child(page.grow(1.0).min_h(0.0))
}

/// The page's dialogs, viewer and menu, for the window's own corner: they cover all of it.
pub fn overlays<H: ImagesHost>(h: &H) -> Vec<El> {
    let ui = h.images();
    let mut layers = Vec::new();
    layers.extend(viewer::view(h));
    if let Some(editor) = &ui.editor {
        layers.extend(consent::view(h, editor));
        layers.extend(editor::dialogs(h, editor));
    }
    if let Some(home) = &ui.home {
        layers.extend(home::dialogs(h, home));
    }
    layers.extend(menu::view(h));
    layers
}

/// Full-height studio chrome: a header that drags the window, then an unscrolled body
/// (`studio-surface.tsx`).
pub(crate) fn surface<H: ImagesHost>(h: &H, title: &str, actions: Vec<El>, body: El) -> El {
    let Look { p, t, .. } = h.images_look();
    let (leading, trailing) = h.images_header_insets();
    let mut header =
        row().key("images-header").window_drag().min_h(52.0).items_center().gap(12.0).pl(leading).pr(trailing).child(
            text(title.to_owned())
                .key("images-title")
                .role("heading")
                .level(1)
                .font(t.semibold)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if !actions.is_empty() {
        header = header.child(row().no_window_drag().items_center().gap(8.0).children(actions));
    }
    col().w_full().h_full().min_h(0.0).fill(p.background).child(header).child(body.grow(1.0).min_h(0.0).w_full())
}

/// A small button that changes the state.
pub(crate) fn small<H: ImagesHost>(
    key: impl Into<String>,
    label: &str,
    variant: Variant,
    press: impl Fn(&mut ImagesUi, &mut Ctx<'_>) + 'static,
) -> Button<H> {
    Button::new(key, label).variant(variant).size(Size::Small).on_press(on(press))
}

/// The last step of every button here.
pub(crate) trait Finish {
    /// Draws the button. Return presses it, as it does an HTML one.
    fn finish<H: ImagesHost>(self, h: &H) -> El;
}

impl<S: 'static> Finish for Button<S> {
    fn finish<H: ImagesHost>(self, h: &H) -> El {
        let Look { p, t, m, .. } = h.images_look();
        self.reduced(m.reduced).build(&p, &t).press_on_return()
    }
}

pub(crate) fn secondary(s: impl Into<String>, p: &Pal, t: &Type) -> El {
    text(s.into()).font(t.small).color(p.text2)
}

const fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

/// `over` at its alpha on an opaque `under`.
pub(crate) fn over(over: Color, under: Color) -> Color {
    Color {
        r: mix(under.r, over.r, over.a),
        g: mix(under.g, over.g, over.a),
        b: mix(under.b, over.b, over.a),
        a: under.a + over.a * (1.0 - under.a),
    }
}

/// How a text field looks: one `Input` line, or a compact `Textarea` of this many rows.
pub(crate) enum FieldKind {
    Line,
    Rows(u16),
}

/// A text field whose every change runs `changed`. The shared `Input` and `Textarea` reach their
/// text through plain functions, which cannot name one of many nodes.
pub(crate) struct Field<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub placeholder: &'a str,
    pub kind: FieldKind,
    pub edit: &'a TextEdit,
    /// Drawn before the text.
    pub icon: Option<&'static rune::Icon>,
}

impl Field<'_> {
    pub(crate) fn build<H: ImagesHost>(
        self,
        h: &H,
        access: impl for<'a> Fn(&'a mut ImagesUi) -> &'a mut TextEdit + 'static,
        changed: impl Fn(&mut ImagesUi, &mut Ctx<'_>) + 'static,
        input: impl FnOnce(El) -> El,
    ) -> El {
        let Look { p, t, .. } = h.images_look();
        let focused = h.images().focused_field.as_deref() == Some(self.key);
        let name = self.key.to_owned();
        let mut field = text_input(self.edit, t.regular)
            .key(self.key.to_owned())
            .label(self.label.to_owned())
            .placeholder(self.placeholder.to_owned(), p.text2)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .no_focus_ring()
            .on_focus_change(move |h: &mut H, focused: bool, _: &mut Tx| {
                let field = &mut h.images_parts().0.focused_field;
                if focused {
                    *field = Some(name.clone());
                } else if field.as_deref() == Some(name.as_str()) {
                    *field = None;
                }
            })
            .on_edit(rune::edit_access::<H, _>(move |h: &mut H| access(h.images_parts().0)))
            .on_input_change(move |h: &mut H, tx: &mut Tx| act(h, tx, |ui, cx| changed(ui, cx)));
        let mut shell = row()
            .key(format!("{}-shell", self.key))
            .px(12.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .hover_border(aiden_ui::components::field::hover_border(&p))
            .fill(if focused { p.control } else { p.input })
            .focus_within_flat();
        match self.kind {
            FieldKind::Line => {
                field = field.single_line();
                shell = shell.items_center().h(32.0);
            }
            FieldKind::Rows(rows) => {
                field = field.spellcheck(true);
                shell = shell.py(8.0).min_h(16.0 + f32::from(rows) * t.regular.line_height);
            }
        }
        if let Some(icon) = self.icon {
            shell = shell.gap(8.0).child(rune::icon(icon, 14.0).color(p.text3));
        }
        shell.child(input(field))
    }
}

fn local(h: &impl ImagesHost, at: i64) -> Option<OffsetDateTime> {
    let millis = i128::from(at) + i128::from(h.images_utc_offset_ms(at));
    OffsetDateTime::from_unix_timestamp_nanos(millis * 1_000_000).ok()
}

/// "Oct 20, 2026".
pub(crate) fn date(h: &impl ImagesHost, at: i64) -> String {
    let format = time::macros::format_description!("[month repr:short] [day padding:none], [year]");
    local(h, at).and_then(|at| at.format(format).ok()).unwrap_or_default()
}

/// "Oct 20, 2026, 9:00 AM".
pub(crate) fn date_time(h: &impl ImagesHost, at: i64) -> String {
    let format = time::macros::format_description!(
        "[month repr:short] [day padding:none], [year], [hour repr:12 padding:none]:[minute] [period]"
    );
    local(h, at).and_then(|at| at.format(format).ok()).unwrap_or_default()
}

/// `Tabs`: selection follows focus, and the arrows wrap. The shared one cannot open a route: its
/// `select` has no transaction.
pub(crate) fn tab_bar<H: ImagesHost, V: Copy + PartialEq + 'static, const N: usize>(
    h: &H,
    key: &'static str,
    label: &str,
    items: [(&'static str, &'static str, V); N],
    value: V,
    select: fn(&mut ImagesUi, V),
) -> El {
    use aiden_ui::FocusExt as _;
    use aiden_ui::components::controls::option_key;
    let Look { p, t, .. } = h.images_look();
    let mut list = row().key(key).role("tablist").label(label.to_owned()).gap(4.0).focus_group();
    for (index, (id, name, choice)) in items.into_iter().enumerate() {
        let selected = choice == value;
        list = list.child(
            el().key(option_key(key, id))
                .role("tab")
                .label(name)
                .focus_selected(selected)
                .focusable(true)
                .h(28.0)
                .px(12.0)
                .items_center()
                .radius(RADII.menu)
                .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
                .hover_fill(p.control)
                .focus_default(&p)
                .child(text(name).font(t.button).color(if selected { p.text } else { p.text2 }))
                .on_press(on::<H>(move |ui, _| select(ui, choice)))
                .on_key(move |h: &mut H, event: &KeyEvent, tx: &mut Tx| {
                    let to = match event.key {
                        Key::Left => (index + N - 1) % N,
                        Key::Right => (index + 1) % N,
                        Key::Home => 0,
                        Key::End => N - 1,
                        _ => return false,
                    };
                    let (id, _, choice) = items[to];
                    tx.focus(option_key(key, id), true);
                    act(h, tx, |ui, _| select(ui, choice));
                    true
                }),
        );
    }
    list
}
