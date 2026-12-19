//! The formatting bar above a note or text item (`renderer/design/design-format-bar.tsx`): size,
//! colours, marks, a link, lists and a comment.

use std::rc::Rc;

use aiden_design_core::schema::{DesignColor, DesignFrame, DesignFrameKind, DesignTextSize};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, popover};
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::edit::{Block, Mark};
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::canvas_shell::design_canvas_state::DesignCanvasShell;
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;
use crate::canvas_shell::text_editing::LINK_INPUT_KEY;
use crate::panels::menu_button::{ButtonMenus, MenuChoose, menu_button};
use crate::panels::styled_input_with_key;

const BAR_KEY: &str = "design-format-bar";
const LINK_KEY: &str = "design-format-link";
/// The bar's height and how far it sits above its item.
const BAR_H: f32 = 36.0;
const BAR_GAP: f32 = 10.0;

const SIZES: [(DesignTextSize, &str); 3] =
    [(DesignTextSize::Small, "Small"), (DesignTextSize::Medium, "Medium"), (DesignTextSize::Large, "Large")];

/// The palette in menu order, as its names read in menus.
pub const COLOR_NAMES: [(DesignColor, &str); 9] = [
    (DesignColor::Ink, "Ink"),
    (DesignColor::Gray, "Gray"),
    (DesignColor::Blue, "Blue"),
    (DesignColor::Green, "Green"),
    (DesignColor::Yellow, "Yellow"),
    (DesignColor::Red, "Red"),
    (DesignColor::Purple, "Purple"),
    (DesignColor::Teal, "Teal"),
    (DesignColor::Pink, "Pink"),
];

/// Paper colours a note can take.
const NOTE_FILLS: [DesignColor; 8] = [
    DesignColor::Yellow,
    DesignColor::Green,
    DesignColor::Blue,
    DesignColor::Purple,
    DesignColor::Pink,
    DesignColor::Red,
    DesignColor::Teal,
    DesignColor::Gray,
];

/// A palette colour's name.
#[must_use]
pub fn color_name(color: DesignColor) -> &'static str {
    COLOR_NAMES.iter().find(|(entry, _)| *entry == color).map_or("Ink", |(_, name)| *name)
}

fn color_by_name(name: &str) -> Option<DesignColor> {
    COLOR_NAMES.iter().find(|(_, entry)| *entry == name).map(|(color, _)| *color)
}

fn radio(name: &str, checked: bool) -> MenuEntry {
    MenuEntry::Radio { item: MenuItem::new(name, name), checked }
}

fn menus_mut<S: HasDesignCanvasShell>(s: &mut S) -> &mut ButtonMenus {
    &mut s.shell_mut().text.menus
}

/// The bar for the item being edited or the only one selected, placed above it on the pane.
pub(crate) fn format_bar<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    motion: &Motion,
    pal: &Pal,
    ty: &Type,
) -> Option<El> {
    let frame = state.formatted_frame()?;
    let zoom = state.zoom();
    let x = (frame.x * zoom + state.viewport.x) as f32;
    let y = (frame.y * zoom + state.viewport.y) as f32;
    let note = frame.kind == DesignFrameKind::Note;
    let edit = state.note_edits.get(&frame.id).cloned().unwrap_or_default();
    let separator = || el().w(1.0).h(16.0).mx(4.0).fill(pal.separator).a11y_hidden();

    let mut bar = row()
        .key(BAR_KEY)
        .role("toolbar")
        .label(if note { "Note formatting" } else { "Text formatting" })
        .absolute(x.max(4.0), (y - BAR_GAP - BAR_H).max(4.0))
        .h(BAR_H)
        .items_center()
        .gap(2.0)
        .px(4.0)
        .radius(RADII.button)
        .fill(pal.popover)
        .raise()
        .child(size_menu::<S>(state, &frame, motion, pal, ty))
        .child(color_menu::<S>(state, &frame, false, motion, pal, ty))
        .child(separator());
    for (key, label, glyph, mark) in [
        ("bold", "Bold", &lucide::BOLD, Mark::Bold),
        ("italic", "Italic", &lucide::ITALIC, Mark::Italic),
        ("underline", "Underline", &lucide::UNDERLINE, Mark::Underline),
    ] {
        let on = shows_mark(state, &edit, &mark);
        bar = bar.child(
            tool::<S>(&format!("design-format-{key}"), label, glyph, on)
                .on_press(move |s: &mut S, tx: &mut Tx| s.shell_mut().format_mark(mark.clone(), tx))
                .build(pal, ty),
        );
    }
    let mut link = el().key("design-format-link-root").child(
        tool::<S>(LINK_KEY, "Link", &lucide::LINK, edit.active_link().is_some())
            .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().open_link_field(tx))
            .build(pal, ty),
    );
    if state.text.link_open {
        link = link.child(link_popover::<S>(state, edit.active_link().is_some(), motion, pal, ty));
    }
    bar = bar.child(link).child(separator());
    for (key, label, glyph, block) in [
        ("bullets", "Bulleted list", &lucide::LIST, Block::Bullet(0)),
        ("numbers", "Numbered list", &lucide::LIST_ORDERED, Block::Numbered(0)),
    ] {
        let on = std::mem::discriminant(&edit.active_block()) == std::mem::discriminant(&block);
        bar = bar.child(
            tool::<S>(&format!("design-format-{key}"), label, glyph, on)
                .on_press(move |s: &mut S, tx: &mut Tx| s.shell_mut().format_list(block, tx))
                .build(pal, ty),
        );
    }
    bar = bar.child(separator());
    if note {
        bar = bar.child(color_menu::<S>(state, &frame, true, motion, pal, ty));
    }
    let id = frame.id.clone();
    let comment = if note { "Comment on this note" } else { "Comment on this text" };
    Some(
        bar.child(
            tool::<S>("design-format-comment", comment, &lucide::MESSAGE_SQUARE_PLUS, false)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    let shell = s.shell_mut();
                    shell.finish_text_edit();
                    shell.comment_on(&id, Some(tx));
                })
                .build(pal, ty),
        ),
    )
}

/// Whether the bar shows a mark as on: at the caret, or over all the words when nobody is editing.
fn shows_mark(state: &DesignCanvasShell, edit: &TextEdit, mark: &Mark) -> bool {
    if state.text.editing.is_some() {
        return edit.active_marks().contains(mark);
    }
    !edit.text.is_empty()
        && edit.marks().iter().any(|range| range.mark == *mark && range.start == 0 && range.end == edit.text.len())
}

fn tool<S: 'static>(key: &str, label: &str, glyph: &'static rune::Icon, on: bool) -> Button<S> {
    Button::new(key.to_owned(), label.to_owned())
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .pressed(on)
}

fn trigger<S: HasDesignCanvasShell>(key: &'static str, label: String, glyph: &'static rune::Icon) -> Button<S> {
    Button::new(key, label)
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .on_press(move |s: &mut S, _: &mut Tx| menus_mut(s).toggle(key))
}

fn size_menu<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    const KEY: &str = "design-format-size";
    let rest = if frame.kind == DesignFrameKind::Note { DesignTextSize::Small } else { DesignTextSize::Medium };
    let size = frame.size.unwrap_or(rest);
    let name = SIZES.iter().find(|(entry, _)| *entry == size).map_or("Small", |(_, name)| *name);
    let entries = SIZES.iter().map(|(entry, name)| radio(name, *entry == size)).collect();
    let id = frame.id.clone();
    let choose: MenuChoose<S> = Rc::new(move |s: &mut S, picked: &str, tx: &mut Tx| {
        if let Some((size, _)) = SIZES.iter().find(|(_, name)| *name == picked) {
            s.shell_mut().format_size(&id, *size, tx);
        }
    });
    let button = trigger::<S>(KEY, format!("Text size: {name}"), &lucide::A_LARGE_SMALL).build(p, t);
    menu_button(KEY, button, "Text size", entries, &state.text.menus, Rc::new(menus_mut::<S>), choose, m, p, t)
}

/// The text colour menu, or a note's paper colour menu.
fn color_menu<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    paper: bool,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    const DEFAULT: &str = "Default";
    let (key, label, glyph, current) = if paper {
        ("design-format-fill", "Note colour", &lucide::PAINT_BUCKET, frame.fill)
    } else {
        let color = frame.color.filter(|color| *color != DesignColor::Ink);
        ("design-format-color", "Text colour", &lucide::PALETTE, color)
    };
    let mut entries = vec![radio(DEFAULT, current.is_none())];
    if paper {
        entries.extend(NOTE_FILLS.iter().map(|color| radio(color_name(*color), current == Some(*color))));
    } else {
        let colors = COLOR_NAMES.iter().filter(|(color, _)| *color != DesignColor::Ink);
        entries.extend(colors.map(|(color, name)| radio(name, current == Some(*color))));
    }
    let id = frame.id.clone();
    let choose: MenuChoose<S> = Rc::new(move |s: &mut S, picked: &str, tx: &mut Tx| {
        let color = color_by_name(picked);
        if paper {
            s.shell_mut().format_fill(&id, color, tx);
        } else {
            s.shell_mut().format_color(&id, color, tx);
        }
    });
    let button = trigger::<S>(key, format!("{label}: {}", current.map_or(DEFAULT, color_name)), glyph).build(p, t);
    menu_button(key, button, label, entries, &state.text.menus, Rc::new(menus_mut::<S>), choose, m, p, t)
}

fn link_popover<S: HasDesignCanvasShell>(state: &DesignCanvasShell, linked: bool, m: &Motion, p: &Pal, t: &Type) -> El {
    let field = styled_input_with_key::<S>(
        LINK_INPUT_KEY,
        "Link address",
        None,
        &state.text.link_edit,
        "https://example.com",
        true,
        false,
        |s: &mut S| &mut s.shell_mut().text.link_edit,
        |_: &mut S, _: bool, _: &mut Tx| {},
        |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            match ev.key {
                Key::Enter => s.shell_mut().submit_link(tx),
                Key::Escape => s.shell_mut().cancel_link(tx),
                _ => return false,
            }
            true
        },
        p,
        t,
    )
    .w(240.0);
    let mut actions = row().gap(8.0).justify_end().w_full();
    if linked {
        actions = actions.child(
            Button::<S>::new("design-format-link-remove", "Remove link")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().apply_link(None, tx))
                .build(p, t),
        );
    }
    actions = actions.child(
        Button::<S>::new("design-format-link-save", if linked { "Save" } else { "Add link" })
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().submit_link(tx))
            .build(p, t),
    );
    let mut body = col().gap(8.0).child(field);
    if state.text.link_invalid {
        body =
            body.child(text("Use a web or email address.").role("alert").font(t.small).color(p.status(Tone::Red).ink));
    }
    popover::<S>(
        "design-format-link-popover",
        LINK_KEY,
        body.child(actions),
        12.0,
        |s: &mut S, tx: &mut Tx| s.shell_mut().cancel_link(tx),
        m,
        p,
    )
    .label("Link")
    .raise()
}
