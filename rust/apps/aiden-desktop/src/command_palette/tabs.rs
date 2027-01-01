//! The palette's mode tabs, under the search field: Tab reaches the strip, ←→ (or a click)
//! switches what is searched and keeps the query.

use aiden_ui::ShapeExt as _;
use std::rc::Rc;

use aiden_keymap::CommandId;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, Key, Tx, el, row, text};

use super::{PALETTE_INPUT_KEY, PaletteMode, RESULTS_PAGE_SIZE, mode_row_id};
use crate::app::App;

/// The strip's key.
pub const PALETTE_TABS_KEY: &str = "command-palette-tabs";
/// The strip's row height, taken from the list under it.
pub(super) const STRIP_HEIGHT: f32 = 36.0;

/// Every mode, in strip order.
pub const PALETTE_TABS: [PaletteMode; 7] = [
    PaletteMode::Root,
    PaletteMode::Chats,
    PaletteMode::Bots,
    PaletteMode::Models,
    PaletteMode::Providers,
    PaletteMode::Settings,
    PaletteMode::Workspaces,
];

/// What a mode's tab says.
pub fn tab_label(mode: PaletteMode) -> &'static str {
    match mode {
        PaletteMode::Root => "All",
        PaletteMode::Bots => "Bots",
        PaletteMode::Chats => "Chats",
        PaletteMode::Models => "Models",
        PaletteMode::Providers => "Providers",
        PaletteMode::Settings => "Settings",
        PaletteMode::Workspaces => "Workspaces",
    }
}

/// A mode's tab key.
pub fn tab_key(mode: PaletteMode) -> String {
    format!("{PALETTE_TABS_KEY}-{}", tab_label(mode).to_lowercase())
}

/// Switches the open palette to `mode` and searches it for the same query. A tab is a filter, not
/// a command, so it never enters the recent commands (which order the command list).
fn switch(s: &mut App, mode: PaletteMode) {
    let Some(p) = &mut s.command_palette else { return };
    if p.mode == mode {
        return;
    }
    p.mode = mode;
    p.selected_id = None;
    p.page_limit = RESULTS_PAGE_SIZE;
    if mode != PaletteMode::Root {
        // Escape steps back to the command that opens this mode.
        p.recent_root_command = Some(mode_row_id(mode).to_owned());
    }
}

pub(super) fn strip(s: &App, current: PaletteMode, p: &Pal, t: &Type) -> El {
    // As its command, the Bots page is there only where Bots are.
    let offered =
        |mode: &PaletteMode| *mode != PaletteMode::Bots || s.kernel.commands.can_run(CommandId::BotsSearch, s);
    let shown: Rc<[PaletteMode]> = PALETTE_TABS.into_iter().filter(offered).collect();
    let mut tabs = row()
        .key(PALETTE_TABS_KEY)
        .role("tablist")
        .label("Search in")
        .focus_group()
        .w_full()
        .h(STRIP_HEIGHT)
        .px(12.0)
        .gap(4.0)
        .items_center()
        .scroll_x();
    for (index, mode) in shown.iter().copied().enumerate() {
        let shown = shown.clone();
        let selected = mode == current;
        tabs = tabs.child(
            el().key(tab_key(mode))
                .role("tab")
                .label(tab_label(mode))
                .controls(super::PALETTE_LIST_KEY)
                .focus_selected(selected)
                .focusable(true)
                .h(28.0)
                .px(12.0)
                .items_center()
                .button_shape()
                .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
                .hover_fill(p.control)
                .focus_default(p)
                .child(text(tab_label(mode)).font(t.button).color(if selected { p.text } else { p.text2 }))
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    switch(s, mode);
                    // Typing goes on in the search field.
                    tx.focus(PALETTE_INPUT_KEY, false);
                })
                .on_key(move |s: &mut App, ev, tx: &mut Tx| {
                    if ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
                        return false;
                    }
                    if ev.key == Key::Escape {
                        // Steps back a mode, as in the search field, before the dialog's own dismiss.
                        return super::handle_key(s, ev, tx);
                    }
                    let n = shown.len();
                    let next = match ev.key {
                        Key::Right => (index + 1) % n,
                        Key::Left => (index + n - 1) % n,
                        Key::Home => 0,
                        Key::End => n - 1,
                        _ => return false,
                    };
                    switch(s, shown[next]);
                    tx.focus(tab_key(shown[next]), true);
                    true
                }),
        );
    }
    tabs
}
