//! The card that takes a note about chosen lines and adds both to the next message: under a diff
//! line in Review (`review-panel.tsx`), under the editor in Files (`files-panel.tsx`).

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::input_with;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Color, El, Key, KeyEvent, TextEdit, TextStyle, Tx, col, row, text};

use crate::app::App;

/// `placeholder` of the note.
const PLACEHOLDER: &str = "Add a comment for Aiden (optional)…";
/// `max-w-lg`.
const MAX_W: f32 = 512.0;

/// The keys of one place's card.
#[derive(Clone, Copy, Debug)]
pub struct CardKeys {
    pub card: &'static str,
    pub note: &'static str,
    pub cancel: &'static str,
    pub add: &'static str,
}

/// The note a person writes about lines, and whether they are typing in it.
#[derive(Clone, Debug, Default)]
pub struct Note {
    pub edit: TextEdit,
    pub focused: bool,
}

/// What a place does with its card.
#[derive(Clone, Copy)]
pub(crate) struct CardActions {
    pub note: fn(&mut App) -> &mut Note,
    pub add: fn(&mut App, &mut Tx),
    pub cancel: fn(&mut App, &mut Tx),
}

/// The tint over lines that were commented on (`bg-status-accent-surface/50`).
pub(crate) fn commented_fill(p: &Pal) -> Color {
    let fill = p.status(Tone::Accent).surface;
    fill.alpha(fill.a * 0.5)
}

/// The band with the card for the lines `range` (`L5`, `L5-L9`).
pub(crate) fn comment_card(keys: CardKeys, range: &str, note: &Note, actions: CardActions, p: &Pal, t: &Type) -> El {
    let CardActions { note: access, add, cancel } = actions;
    let lines_font = TextStyle { size: t.small.size, line_height: t.small.line_height, weight: 500.0, ..t.code };
    let label = row()
        .items_center()
        .gap(4.0)
        .child(text("Comment on").font(t.small).color(p.text2))
        .child(text(range.to_owned()).font(lines_font).color(p.accent_text));
    let field = input_with(
        keys.note,
        &format!("Review comment for {range}"),
        None,
        &note.edit,
        PLACEHOLDER,
        note.focused,
        false,
        move |s: &mut App| &mut access(s).edit,
        move |s: &mut App, on, _| access(s).focused = on,
        move |s: &mut App, ev: &KeyEvent, tx| {
            match ev.key {
                Key::Enter if !ev.mods.shift => add(s, tx),
                Key::Escape => cancel(s, tx),
                _ => return false,
            }
            true
        },
        p,
        t,
    );
    let button = |key: &str, label: &str, variant| Button::<App>::new(key, label).variant(variant).size(Size::Small);
    let buttons = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            button(keys.cancel, "Cancel", Variant::Transparent)
                .on_press(move |s: &mut App, tx| cancel(s, tx))
                .build(p, t),
        )
        .child(
            button(keys.add, "Add to chat", Variant::Filled).on_press(move |s: &mut App, tx| add(s, tx)).build(p, t),
        );
    let card = col()
        .key(keys.card)
        .role("group")
        .label(format!("Comment on {range}"))
        .w_full()
        .max_w(MAX_W)
        .padding(12.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .child(label)
        .child(field.mt(8.0))
        .child(buttons.mt(10.0));
    col().w_full().px(12.0).py(10.0).fill(p.well).child(p.apply_shadows(card, p.elevation.popover))
}
