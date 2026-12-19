//! Rune UI panels for Design Mode (`aiden-feature-design-mode::panels`):
//! component card picker, canvas region, consistency checks panel, element chips bar,
//! find overlay, layout shell, arrange/layers/code side panel, toolbar, and tweaks panel.

pub mod canvas_region;
pub mod component_card_picker;
pub mod consistency_panel;
pub mod element_chips;
pub mod find;
pub mod item_properties;
pub mod layout;
pub mod menu_button;
pub mod reorder;
pub mod side_panel;
pub mod toolbar;
pub mod tweaks_panel;

use aiden_shared::text_match::{MatchRange, match_segments};
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::field::hover_border;
use aiden_ui::{Pal, Type};
use rune::{El, KeyEvent, TextEdit, TextStyle, Tx, row, text, text_input};

/// Render `<MatchText text ranges />` for char-indexed [`MatchRange`] spans as plain Rune text
/// runs: matched spans use `p.match_text` with `role="mark"`, no fill or border, and never parse HTML.
pub fn match_text_el(text_str: &str, ranges: &[MatchRange], font: TextStyle, p: &Pal) -> El {
    let segments = match_segments(text_str, ranges);
    if segments.len() == 1 && !segments[0].matched {
        return text(text_str.to_owned()).font(font).color(p.text).truncate().min_w(0.0);
    }
    let mut line = row().items_center().min_w(0.0);
    for seg in segments {
        if seg.matched {
            line = line.child(text(seg.text).role("mark").font(font).color(p.match_text).nowrap());
        } else {
            line = line.child(text(seg.text).font(font).color(p.text).nowrap());
        }
    }
    line
}

/// Render `<MatchText text ranges />` when `ranges` are UTF-16 code-unit ranges (such as from
/// [`crate::frame_helpers::frame_search::search_frames`]).
pub fn match_text_el_utf16(text_str: &str, utf16_ranges: &[MatchRange], font: TextStyle, p: &Pal) -> El {
    if utf16_ranges.is_empty() || text_str.is_ascii() {
        return match_text_el(text_str, utf16_ranges, font, p);
    }
    let mut u16_to_char: Vec<(usize, usize)> = Vec::new();
    let mut u16_pos = 0usize;
    let mut char_pos = 0usize;
    for ch in text_str.chars() {
        u16_to_char.push((u16_pos, char_pos));
        u16_pos += ch.len_utf16();
        char_pos += 1;
    }
    u16_to_char.push((u16_pos, char_pos));
    let to_char = |u16_idx: usize| -> usize {
        match u16_to_char.binary_search_by_key(&u16_idx, |(u, _)| *u) {
            Ok(i) => u16_to_char[i].1,
            Err(i) => u16_to_char.get(i).map_or(char_pos, |(_, c)| *c),
        }
    };
    let char_ranges: Vec<MatchRange> = utf16_ranges.iter().map(|r| to_char(r.start)..to_char(r.end)).collect();
    match_text_el(text_str, &char_ranges, font, p)
}

/// Styled single-line input matching `aiden_ui::components::field::input` tokens, accepting capturing
/// closures, with a key-preview handler attached directly to the `text_input`
/// so keys like `Enter`, `Escape`, and arrow navigation run before `text_input`'s built-in handler.
#[allow(clippy::too_many_arguments, reason = "shared styled text input builder")]
pub(crate) fn styled_input_with_key<S: 'static>(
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
    let mut field = text_input(edit, t.regular)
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
        .px(12.0)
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
