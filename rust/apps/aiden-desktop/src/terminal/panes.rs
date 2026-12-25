//! How the terminal's panes are drawn: each screen in its own island, so a line of output, a
//! blink of the cursor or a step of a selection redraws that screen and nothing else, and the
//! input method's caret over the active cursor.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use aiden_core::Platform;
use aiden_feature_terminal::{
    GridSource, ImeSyncState, PaneDrawing, PaneIslands, TERMINAL_INPUT_KEY, TerminalColors, TerminalDrawerProps,
    TerminalFindProps, TerminalPaneExtras, TerminalPaneView, clamp_drawer_height, terminal_drawer_with,
};
use aiden_terminal::LocalPty;
use aiden_ui::motion::Motion;
use aiden_ui::{Pal, Type};
use rune::{El, Ime, Tx};

use super::{MIN_CHAT_HEIGHT, MIN_DRAWER_HEIGHT};
use crate::app::App;
use crate::hosts::kit;
use crate::quick_view::active_workspace_info;

/// What the drawer shows around the screens that a running program changes.
#[derive(Clone, Debug, PartialEq)]
struct DrawerFrame {
    /// Every tab's foreground program.
    programs: Vec<(usize, Option<String>)>,
    /// The panes on screen, and whether each offers to add its selection to the chat.
    panes: Vec<(usize, bool)>,
    find_label: String,
    find_matches: bool,
}

/// How the panes were last drawn.
#[derive(Debug, Default)]
pub(super) struct DrawnPanes {
    islands: PaneIslands,
    /// The frame around the screens, as the last view drew it.
    frame: RefCell<Option<DrawerFrame>>,
    ime: Cell<ImeSyncState>,
    /// Whether the input method composes in the terminal now.
    composes: bool,
    /// A screen reader is on: it reads the screens as part of the window, without islands.
    read_aloud: bool,
}

fn frame(s: &App) -> DrawerFrame {
    let selects =
        |id| s.terminal.pane_by_id(id).is_some_and(|pane| pane.with_screen(|vt| vt.selection_action_visible()));
    DrawerFrame {
        programs: s.terminal.panes.iter().map(|pane| (pane.id, pane.foreground_command())).collect(),
        panes: s.terminal.visible_pane_ids().into_iter().map(|id| (id, selects(id))).collect(),
        find_label: s.terminal.find.match_count_label(),
        find_matches: !s.terminal.find.matches.is_empty(),
    }
}

/// Whether everything around the screens is still as it was drawn.
fn frame_stands(s: &App) -> bool {
    s.terminal.drawn.frame.borrow().as_ref() == Some(&frame(s))
}

/// Everything a pane's screen shows, as one number: its content, blink, find and link highlights.
fn revision(s: &App, pane: &LocalPty) -> u64 {
    let active = s.terminal.active_pane_id == Some(pane.id);
    pane.revision()
        .wrapping_mul(31)
        .wrapping_add(if active { s.terminal.cursor_blink_epoch } else { 0 })
        .wrapping_mul(31)
        .wrapping_add(if active { s.terminal.find_epoch } else { 0 })
        .wrapping_mul(31)
        .wrapping_add(s.terminal.hovered_link_epoch)
}

/// Redraws the screens that changed. Returns false when the whole window must be drawn instead:
/// something around them changed too, or they are not in islands on screen.
pub(super) fn redraw(s: &App, tx: &mut Tx) -> bool {
    if !frame_stands(s) {
        return false;
    }
    let shown = s.terminal.visible_pane_ids();
    let shown: Vec<(usize, u64)> =
        shown.into_iter().filter_map(|id| s.terminal.pane_by_id(id).map(|pane| (id, revision(s, pane)))).collect();
    s.terminal.drawn.islands.redraw(&shown, tx)
}

/// Ends a handler that changed only what `pane_id`'s screen shows.
pub(super) fn redraw_only(s: &App, pane_id: usize, tx: &mut Tx) {
    if frame_stands(s) {
        s.terminal.drawn.islands.redraw_only(pane_id, tx);
    }
}

/// Sends typed text to the active shell and returns to its last line.
pub(super) fn type_bytes(s: &mut App, bytes: &[u8], tx: &mut Tx) -> bool {
    let Some(pane) = s.terminal.active_pane_mut() else { return false };
    pane.with_screen_mut(|vt| {
        vt.scroll_to_bottom();
    });
    pane.write_input(bytes);
    let pane_id = pane.id;
    redraw_only(s, pane_id, tx);
    true
}

/// `App::on_ime`: text the input method composed goes to the shell whole. What it is still
/// composing shows in its own window, as over Electron's hidden terminal field.
pub fn on_ime(s: &mut App, ev: &Ime, tx: &mut Tx) -> bool {
    let Ime::Commit(text) = ev else { return false };
    if text.is_empty() || !s.terminal.is_open() || !tx.focus_within(TERMINAL_INPUT_KEY) {
        return false;
    }
    let now_ms = s.now();
    s.terminal.reset_cursor_blink(now_ms);
    type_bytes(s, text.as_bytes(), tx)
}

/// Whether the input method composes in the terminal. Not on macOS: with an input method on, a
/// held key there opens the accent menu instead of repeating, which breaks moving by holding a key.
fn composes(s: &App) -> bool {
    s.env.platform != Platform::MacOs && s.terminal.is_open() && s.terminal.input_focused
}

/// The active pane's cursor cell; a program that hides the cursor leaves the caret where it was.
fn ime_cell(s: &App) -> Option<(u16, u16)> {
    if !s.terminal.drawn.composes {
        return None;
    }
    let pane = s.terminal.active_pane_id.and_then(|id| s.terminal.pane_by_id(id))?;
    let cursor = pane.with_screen(|vt| vt.visible_cursor());
    Some(cursor.or_else(|| s.terminal.drawn.ime.get().drawn_at()).unwrap_or_default())
}

/// Moves the input method's caret with the cursor once it rests, shows or hides it with the
/// focus, and takes the screens out of their islands while a screen reader is on. Returns whether
/// the window must be drawn.
pub(super) fn follow_focus(s: &mut App, tx: &Tx) -> bool {
    let (composes, read_aloud) = (composes(s), tx.assistive_technology() || s.shell.a11y_active);
    let changed = (s.terminal.drawn.composes, s.terminal.drawn.read_aloud) != (composes, read_aloud);
    s.terminal.drawn.composes = composes;
    s.terminal.drawn.read_aloud = read_aloud;
    let mut ime = s.terminal.drawn.ime.get();
    let moved = ime_cell(s).is_some_and(|cell| ime.cursor_at(cell, s.now()));
    s.terminal.drawn.ime.set(ime);
    (changed && s.terminal.is_visible()) || moved
}

/// How long until the input method's caret is due to move, if it waits for the cursor to rest.
pub(super) fn ime_wake(s: &App, now_ms: i64) -> Option<Duration> {
    let ms = s.terminal.drawn.ime.get().wake_in_ms(now_ms)?;
    u64::try_from(ms).ok().map(Duration::from_millis)
}

/// Forgets the islands of closed panes.
pub(super) fn sweep(s: &App) {
    s.terminal.drawn.islands.retain(|id| s.terminal.pane_by_id(id).is_some());
}

fn colors(s: &App) -> TerminalColors {
    TerminalColors::from_cascade(aiden_theme::statics::Cascade::applied(s.applied.scheme, &s.applied.tokens))
}

/// A pane's screen as it is now.
pub(super) fn drawing(s: &App, pane_id: usize) -> Option<PaneDrawing> {
    let pane = s.terminal.pane_by_id(pane_id)?;
    let colors = colors(s);
    // Read before the screen, so output that lands in between is drawn again.
    let revision = revision(s, pane);
    let is_active = s.terminal.active_pane_id == Some(pane_id);
    let cursor_on = !is_active || s.terminal.cursor_on;
    let finding = is_active && s.terminal.find.open;
    let hovered_link = s.terminal.hovered_link.as_ref().filter(|(id, _)| *id == pane_id).map(|(_, link)| link.range);
    let code_style = kit(s).1.code;
    let rows = s.terminal.row_caches.borrow_mut().tab(pane_id).rows(revision, &colors, code_style, || {
        pane.with_screen(|vt| GridSource {
            lines: vt.visible_rows(),
            first_abs_row: vt.scrollback_len().saturating_sub(vt.viewport_offset()),
            selection: vt.selection(),
            cursor: cursor_on.then(|| vt.visible_cursor()).flatten(),
            find_matches: if finding { s.terminal.find.matches.clone() } else { Vec::new() },
            active_find_match: if finding { s.terminal.find.active_match() } else { None },
            hovered_link,
        })
    });
    // Read before the screen: both take the session's lock.
    let foreground_command = pane.foreground_command();
    let view = pane.with_screen(|vt| {
        let first_abs_row = vt.scrollback_len().saturating_sub(vt.viewport_offset());
        let visible_count = usize::from(vt.rows());
        let visible_marks = vt
            .prompt_marks()
            .iter()
            .filter(|m| m.abs_row >= first_abs_row && m.abs_row < first_abs_row + visible_count)
            .map(|m| (m.abs_row - first_abs_row, m.kind))
            .collect();
        TerminalPaneView {
            id: pane_id,
            label: s.terminal.label_for_pane(pane_id),
            foreground_command,
            cols: vt.cols(),
            rows,
            visible_cursor: cursor_on.then(|| vt.visible_cursor()).flatten(),
            visible_text: vt.visible_text(),
            first_abs_row,
            selection: vt.selection(),
            selection_action_visible: vt.selection_action_visible(),
            is_mouse_tracking: vt.is_mouse_tracking(),
            visible_marks,
            hovered_link_cursor: hovered_link.is_some(),
        }
    });
    Some(PaneDrawing { view, colors, revision })
}

/// What the drawer itself needs of a pane whose screen is in an island.
fn outline(s: &App, pane: &LocalPty, selection_action_visible: bool) -> TerminalPaneView {
    TerminalPaneView {
        id: pane.id,
        label: s.terminal.label_for_pane(pane.id),
        foreground_command: None,
        cols: 0,
        rows: Vec::new(),
        visible_cursor: None,
        visible_text: String::new(),
        first_abs_row: 0,
        selection: None,
        selection_action_visible,
        is_mouse_tracking: false,
        visible_marks: Vec::new(),
        hovered_link_cursor: false,
    }
}

fn window_height(s: &App) -> f32 {
    s.viewport().1.max(MIN_DRAWER_HEIGHT + MIN_CHAT_HEIGHT)
}

pub(super) fn drawer_height(s: &App) -> f32 {
    clamp_drawer_height(s.terminal.height, window_height(s))
}

/// The terminal drawer.
pub(super) fn draw(s: &App, p: &Pal, t: &Type, m: &Motion) -> Option<El> {
    active_workspace_info(s)?;
    let drawn = &s.terminal.drawn;
    let frame = frame(s);
    let tabs = frame.programs.iter().map(|(id, program)| (*id, s.terminal.label_for_pane(*id), program.clone()));
    let panes = frame.panes.iter().filter_map(|(id, selects)| {
        if drawn.read_aloud {
            return drawing(s, *id).map(|drawing| drawing.view);
        }
        s.terminal.pane_by_id(*id).map(|pane| outline(s, pane, *selects))
    });
    let hide_shortcut = s.bindings().get(aiden_keymap::CommandId::TerminalToggle).map(|binding| {
        let platform = aiden_keymap::accelerator::KeyboardPlatform::from_host(s.env.platform);
        aiden_keymap::accelerator::pretty_accelerator_for_platform(Some(binding), platform)
    });
    let props = TerminalDrawerProps {
        placement: s.terminal.placement,
        colors: colors(s),
        hide_shortcut,
        height: drawer_height(s),
        window_height: window_height(s),
        closing: s.terminal.is_closing(),
        can_open: true,
        split_direction: s.terminal.split_direction,
        tabs: tabs.collect(),
        panes: panes.collect(),
        active_pane_id: s.terminal.active_pane_id,
        find: TerminalFindProps {
            open: s.terminal.find.open,
            edit: &s.terminal.find_edit,
            match_count_label: frame.find_label.clone(),
            has_matches: frame.find_matches,
        },
    };
    let ime_cell = ime_cell(s);
    let mut ime = drawn.ime.get();
    ime.drew(ime_cell);
    drawn.ime.set(ime);
    let extras = TerminalPaneExtras { islands: (!drawn.read_aloud).then_some(&drawn.islands), ime_cell };
    let drawer = terminal_drawer_with::<App>(props, extras, p, t, m);
    *drawn.frame.borrow_mut() = Some(frame);
    Some(drawer)
}
