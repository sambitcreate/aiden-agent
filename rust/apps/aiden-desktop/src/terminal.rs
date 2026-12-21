//! Workspace terminal drawer and local PTY sessions wired to `aiden-terminal` +
//! `aiden-feature-terminal` (`renderer/components/terminal-drawer.tsx`, `main/services/terminal.ts`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock, Platform, SystemClock};
pub use aiden_feature_terminal::{
    CLOSE_ANIMATION_MS, ContextMenuState, DEFAULT_DRAWER_HEIGHT, HEADER_HEIGHT, MAX_DRAWER_RATIO, MAX_TERMINAL_PANES,
    MIN_CHAT_HEIGHT, MIN_DRAWER_HEIGHT, PendingClose, SplitDirection, TERMINAL_ADD_TO_CHAT_KEY, TERMINAL_CLEAR_KEY,
    TERMINAL_CLOSE_DIALOG_KEY, TERMINAL_CONTEXT_MENU_KEY, TERMINAL_DRAWER_KEY, TERMINAL_EMPTY_NEW_KEY,
    TERMINAL_FIND_BAR_KEY, TERMINAL_FIND_CLOSE_KEY, TERMINAL_FIND_COUNT_KEY, TERMINAL_FIND_INPUT_KEY,
    TERMINAL_FIND_NEXT_KEY, TERMINAL_FIND_PREV_KEY, TERMINAL_HEADER_KEY, TERMINAL_HEIGHT_STORAGE_KEY,
    TERMINAL_HIDE_KEY, TERMINAL_INPUT_KEY, TERMINAL_MOVE_PLACEMENT_KEY, TERMINAL_NEW_TAB_KEY, TERMINAL_OUTPUT_KEY,
    TERMINAL_RESIZE_HANDLE_KEY, TERMINAL_SPLIT_H_KEY, TERMINAL_SPLIT_V_KEY, TerminalDrawerProps, TerminalFindProps,
    TerminalHost, TerminalPaneView, TerminalPlacement, clamp_drawer_height, max_drawer_height, terminal_drawer,
    terminal_overlay,
};
use aiden_feature_terminal::{
    DEFAULT_CELL_H, DEFAULT_CELL_W, GridSource, MENU_ADD_TO_CHAT, MENU_COPY, MENU_PASTE, MENU_SELECT_ALL, TabRowCaches,
    TerminalColors, TerminalSelectDrag, context_menu_entries,
};
use aiden_shell::resize::{DragLens, ResizeDrag, ResizeEvent};
use aiden_terminal::sessions::{WORKSPACE_EXIT_TIMEOUT, WorkspaceSessions};
use aiden_terminal::{
    CURSOR_BLINK_MS, KeyPress, LocalPty, PtySpec, SelectionDrag, TerminalFindState, TerminalLinkWithRange,
    TerminalPhase, admit_terminal_session, is_terminal_copy_shortcut, is_terminal_host_reserved_shortcut,
    is_terminal_link_pointer_gesture, is_terminal_paste_shortcut, is_terminal_url, should_blink_terminal_cursor,
    terminal_context_filename, terminal_context_text, terminal_link_at_viewport_position,
};
pub use aiden_terminal::{default_shell_candidates, history_file_path};
use aiden_ui::components::overlay::{DialogState, MenuKey, MenuNav, MenuState};
use rune::{El, Key, KeyEvent, Mods, TextEdit, Tx};

use crate::app::{App, WakeSlot};
use crate::hosts::kit;
use crate::quick_view::active_workspace_info;

/// The top bar's terminal toggle (`data-terminal-toggle`).
pub const TERMINAL_TOGGLE_KEY: &str = aiden_shell::top_bar::TERMINAL_TOGGLE_KEY;

/// The size a shell starts at before its pane is first laid out.
const INITIAL_COLS: u16 = 80;
const INITIAL_ROWS: u16 = 24;

/// Drawer lifecycle phase (`integrations.md` §3.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrawerPhase {
    #[default]
    Closed,
    Open,
    Closing {
        until_ms: i64,
    },
}

/// Runtime terminal drawer state on [`App`].
#[derive(Debug)]
pub struct TerminalState {
    pub phase: DrawerPhase,
    pub placement: TerminalPlacement,
    pub height: f32,
    pub resize_drag: Option<ResizeDrag>,
    pub panes: Vec<LocalPty>,
    /// The shells every workspace has run, for the audit before its worktree goes.
    sessions: WorkspaceSessions,
    pub layout_ids: Vec<usize>,
    pub split_direction: SplitDirection,
    pub active_pane_id: Option<usize>,
    pub context_menu: Option<ContextMenuState>,
    /// The context menu's open state and highlighted row.
    pub menu_state: MenuState,
    pub pending_close: Option<PendingClose>,
    pub close_dialog_state: DialogState,
    /// Find bar state and text edit buffer.
    pub find: TerminalFindState,
    pub find_edit: TextEdit,
    find_epoch: u64,
    /// Cursor blink phase (`true` = visible, `false` = hidden during off half-cycle).
    pub cursor_on: bool,
    cursor_blink_anchor_ms: i64,
    cursor_blink_epoch: u64,
    /// Whether keyboard focus is on the terminal input (read each poll), so an unfocused terminal
    /// keeps a steady cursor and never schedules blink wakeups (`shouldBlinkTerminalCursor`).
    pub input_focused: bool,
    /// Whether the window is active; a background or hidden window never blinks.
    pub window_active: bool,
    /// Currently hovered activatable link `(pane_id, link)`.
    pub hovered_link: Option<(usize, TerminalLinkWithRange)>,
    hovered_link_epoch: u64,
    /// The text selection being dragged, and its pane.
    selection_drag: Option<(usize, SelectionDrag)>,
    next_id: usize,
    workspace_id: Option<String>,
    last_seen_revision: u64,
    clock: Arc<SystemClock>,
    /// Each pane's last built screen rows, reused while its revision is unchanged.
    row_caches: std::cell::RefCell<TabRowCaches>,
}

/// What a new shell needs from the app: the active workspace, its folder, and the environment
/// agent commands get (`agentCommandEnvironment()`).
struct SpawnCtx {
    workspace_id: String,
    cwd: PathBuf,
    platform: Platform,
    shell_env: Option<String>,
    env: Vec<(String, String)>,
    user_data: PathBuf,
    wake: WakeSlot,
}

/// `terminalContextAttachment`: the selection as a text attachment, `None` when it is empty or the
/// message has no room for it.
pub fn terminal_context_attachment(
    selection: &aiden_terminal::TerminalContextSelection,
    existing: &[aiden_protocol::Attachment],
    id: String,
) -> Option<aiden_protocol::Attachment> {
    use aiden_shared::attachment_contract::{
        InlineAttachment, attachment_inline_bytes_remaining, attachment_slots_remaining,
    };
    let body = terminal_context_text(selection)?;
    if attachment_slots_remaining(existing.len() as f64) == 0 {
        return None;
    }
    let texts: Vec<Option<String>> = existing.iter().map(|a| a.text.as_ref().map(ToString::to_string)).collect();
    let inlined: Vec<InlineAttachment<'_>> = existing
        .iter()
        .zip(&texts)
        .map(|(attachment, text)| match attachment.kind {
            aiden_protocol::AttachmentKind::Text => InlineAttachment::Text { text: text.as_deref() },
            _ => InlineAttachment::Image { size: attachment.size },
        })
        .collect();
    if body.len() as u64 > attachment_inline_bytes_remaining(&inlined) {
        return None;
    }
    Some(aiden_protocol::Attachment {
        id,
        name: aiden_protocol::JsString::from(terminal_context_filename(selection).as_str()),
        mime_type: "text/plain".to_owned(),
        kind: aiden_protocol::AttachmentKind::Text,
        size: body.len() as f64,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: Some(aiden_protocol::JsString::from(body)),
        extra: Default::default(),
    })
}

fn spawn_ctx(s: &App) -> Option<SpawnCtx> {
    let (workspace_id, _name, cwd) = active_workspace_info(s)?;
    Some(SpawnCtx {
        workspace_id,
        cwd,
        platform: s.env.platform,
        shell_env: shell_env_of(s),
        env: s.env.child_env.clone(),
        user_data: s.paths.user_data.clone(),
        wake: s.services.wake.clone(),
    })
}

impl Default for TerminalState {
    fn default() -> Self {
        Self {
            phase: DrawerPhase::Closed,
            placement: TerminalPlacement::Bottom,
            height: DEFAULT_DRAWER_HEIGHT,
            resize_drag: None,
            panes: Vec::new(),
            sessions: WorkspaceSessions::new(Arc::new(|shell_pid| {
                aiden_worktrees::managed_worktree_session_has_members(i64::from(shell_pid))
                    .map_err(|error| error.to_string())
            })),
            layout_ids: Vec::new(),
            split_direction: SplitDirection::Single,
            active_pane_id: None,
            context_menu: None,
            menu_state: MenuState::new(),
            pending_close: None,
            close_dialog_state: DialogState::new(),
            find: TerminalFindState::default(),
            find_edit: TextEdit::default(),
            find_epoch: 0,
            cursor_on: true,
            cursor_blink_anchor_ms: 0,
            cursor_blink_epoch: 0,
            input_focused: false,
            window_active: true,
            hovered_link: None,
            hovered_link_epoch: 0,
            selection_drag: None,
            next_id: 1,
            workspace_id: None,
            last_seen_revision: 0,
            clock: Arc::new(SystemClock::new()),
            row_caches: std::cell::RefCell::default(),
        }
    }
}

impl TerminalState {
    /// Restores the persisted bottom drawer height from `<userData>/rust-ui-state.json`
    /// (`aiden-agent.terminal-height-v2`), clamped to the window's bounds.
    pub fn restore_height(&mut self, user_data: &Path, window_height: f32) {
        let saved = crate::ui_state::load_from(user_data);
        if let Some(raw) = saved.get(TERMINAL_HEIGHT_STORAGE_KEY).and_then(aiden_json::Value::as_str)
            && let Ok(parsed) = raw.parse::<f32>()
            && parsed.is_finite()
        {
            self.height = clamp_drawer_height(parsed, window_height);
        } else {
            self.height = clamp_drawer_height(self.height, window_height);
        }
    }

    /// Resets the cursor blink cycle to the visible phase so typing or output never leaves the
    /// cursor invisible (`surface.ts:829`).
    pub fn reset_cursor_blink(&mut self, now_ms: i64) {
        if !self.cursor_on {
            self.cursor_on = true;
            self.cursor_blink_epoch = self.cursor_blink_epoch.wrapping_add(1);
        }
        self.cursor_blink_anchor_ms = now_ms;
    }

    pub fn is_open(&self) -> bool {
        self.phase == DrawerPhase::Open
    }

    pub fn is_visible(&self) -> bool {
        self.phase != DrawerPhase::Closed
    }

    pub fn is_closing(&self) -> bool {
        matches!(self.phase, DrawerPhase::Closing { .. })
    }

    /// `closeWorkspaceTerminals(id)`: a deleted workspace's shells end with it.
    pub fn close_workspace(&mut self, workspace_id: &str) {
        if self.workspace_id.as_deref() == Some(workspace_id) {
            self.reset_if_workspace_changed("");
            self.workspace_id = None;
        }
    }

    /// `closeForWorkspaceAndWait(id)`: ends the workspace's shells and waits for them, refusing
    /// while one is still exiting or left a job behind.
    pub fn close_workspace_and_wait(&mut self, workspace_id: &str) -> Result<(), String> {
        self.close_workspace(workspace_id);
        self.sessions.wait_for_workspace(workspace_id, WORKSPACE_EXIT_TIMEOUT)
    }

    /// Whether one more shell may start beside the ones still running.
    fn admit_session(&self) -> Result<(), String> {
        admit_terminal_session(self.panes.iter().filter(|pane| pane.phase() != TerminalPhase::Exited).count())
    }

    fn reset_if_workspace_changed(&mut self, workspace_id: &str) {
        if self.workspace_id.as_deref() != Some(workspace_id) {
            self.panes.clear();
            self.row_caches.take();
            self.layout_ids.clear();
            self.split_direction = SplitDirection::Single;
            self.active_pane_id = None;
            self.context_menu = None;
            self.pending_close = None;
            self.next_id = 1;
            self.workspace_id = Some(workspace_id.to_owned());
        }
    }

    fn spawn_pane(&mut self, ctx: &SpawnCtx) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let history = history_file_path(&ctx.user_data, &ctx.workspace_id);
        let clock: Arc<dyn Clock> = Arc::clone(&self.clock) as Arc<dyn Clock>;
        let wake = ctx.wake.clone();
        let on_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || wake.wake());
        // The shell starts at the pane's first layout, at the size it is shown at.
        let mut pty = LocalPty::spawn_deferred(
            PtySpec {
                id,
                workspace_id: ctx.workspace_id.clone(),
                cwd: &ctx.cwd,
                platform: ctx.platform,
                shell_env: ctx.shell_env.as_deref(),
                env: Some(&ctx.env),
                cols: INITIAL_COLS,
                rows: INITIAL_ROWS,
                history_path: history,
            },
            clock,
            on_wake,
        );
        pty.track_in(self.sessions.clone());
        self.panes.push(pty);
        self.active_pane_id = Some(id);
        id
    }

    fn ensure_pane(&mut self, ctx: &SpawnCtx) {
        self.reset_if_workspace_changed(&ctx.workspace_id);
        if self.panes.is_empty() {
            let id = self.spawn_pane(ctx);
            self.layout_ids = vec![id];
            self.split_direction = SplitDirection::Single;
        } else if self.active_pane_id.is_none() {
            let id = self.panes[0].id;
            self.active_pane_id = Some(id);
            if self.layout_ids.is_empty() {
                self.layout_ids = vec![id];
                self.split_direction = SplitDirection::Single;
            }
        }
    }

    fn new_tab_pane(&mut self, ctx: &SpawnCtx) {
        self.reset_if_workspace_changed(&ctx.workspace_id);
        let id = self.spawn_pane(ctx);
        self.layout_ids = vec![id];
        self.split_direction = SplitDirection::Single;
    }

    fn split_pane(&mut self, direction: SplitDirection, ctx: &SpawnCtx) {
        self.reset_if_workspace_changed(&ctx.workspace_id);
        let base: Vec<usize> = if let Some(active) = self.active_pane_id {
            if self.layout_ids.contains(&active) {
                self.layout_ids.iter().copied().filter(|id| self.panes.iter().any(|p| p.id == *id)).collect()
            } else {
                vec![active]
            }
        } else {
            Vec::new()
        };
        if base.len() >= MAX_TERMINAL_PANES {
            return;
        }
        let id = self.spawn_pane(ctx);
        let mut next_ids = base;
        next_ids.push(id);
        self.layout_ids = next_ids;
        self.split_direction = direction;
    }

    fn pane_by_id(&self, id: usize) -> Option<&LocalPty> {
        self.panes.iter().find(|p| p.id == id)
    }

    fn pane_by_id_mut(&mut self, id: usize) -> Option<&mut LocalPty> {
        self.panes.iter_mut().find(|p| p.id == id)
    }

    fn active_pane_and_find_mut(&mut self) -> (Option<&mut LocalPty>, &mut TerminalFindState) {
        let active_id = self.active_pane_id;
        let pane = active_id.and_then(|id| self.panes.iter_mut().find(|p| p.id == id));
        (pane, &mut self.find)
    }

    fn active_pane_mut(&mut self) -> Option<&mut LocalPty> {
        let id = self.active_pane_id?;
        self.pane_by_id_mut(id)
    }

    fn close_pane_immediately(&mut self, pane_id: usize) {
        self.panes.retain(|p| p.id != pane_id);
        self.layout_ids.retain(|&id| id != pane_id);
        if self.active_pane_id == Some(pane_id) {
            self.active_pane_id = self.panes.first().map(|p| p.id);
        }
        if self.layout_ids.is_empty()
            && let Some(active) = self.active_pane_id
        {
            self.layout_ids = vec![active];
            self.split_direction = SplitDirection::Single;
        }
        if self.context_menu.is_some_and(|m| m.pane_id == pane_id) {
            self.context_menu = None;
        }
        if self.pending_close.as_ref().is_some_and(|p| p.pane_id == pane_id) {
            self.pending_close = None;
        }
    }

    fn label_for_pane(&self, pane_id: usize) -> String {
        let idx = self.panes.iter().position(|p| p.id == pane_id).unwrap_or(0);
        format!("Terminal {}", idx + 1)
    }

    fn visible_pane_ids(&self) -> Vec<usize> {
        let valid: Vec<usize> =
            self.layout_ids.iter().copied().filter(|id| self.panes.iter().any(|p| p.id == *id)).collect();
        if !valid.is_empty() {
            return valid;
        }
        self.active_pane_id.into_iter().filter(|id| self.panes.iter().any(|p| p.id == *id)).collect()
    }
}

fn shell_env_of(s: &App) -> Option<String> {
    s.env.child_env.iter().find(|(k, _)| k == "SHELL").map(|(_, v)| v.clone())
}

/// Strips trailing `:line` or `:line:col` suffix from a file link (`LINE_SUFFIX` in `browser-link-routing.ts`).
fn strip_line_col_suffix(raw: &str) -> &str {
    let mut s = raw;
    for _ in 0..2 {
        if let Some((head, tail)) = s.rsplit_once(':')
            && !tail.is_empty()
            && tail.bytes().all(|b| b.is_ascii_digit())
            && !head.is_empty()
        {
            s = head;
        } else {
            break;
        }
    }
    s
}

fn is_absolute_link_path(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with('/') || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/')
}

/// The workspace-relative path a terminal file link names (`fileRoute` + `workspaceRelativePath`
/// in `browser-link-routing.ts`), or `None` when it is not a file inside the workspace: a URL
/// scheme (`file:`, `javascript:`, …), a `~/` home path, an absolute path outside the folder, or
/// a relative path that climbs out of it. TS opens such links nowhere but the Files panel or the
/// Aiden browser's preview, never the system opener, so a clicked path can't launch a program.
pub fn resolve_terminal_file_link(text: &str, workspace_folder: Option<&Path>) -> Option<String> {
    if is_terminal_url(text) {
        return None;
    }
    let clean = strip_line_col_suffix(text.trim());
    // A URL scheme (`file:`, `javascript:`, `data:`, …) is never a workspace file; a one-letter
    // "scheme" is a Windows drive.
    if let Some((scheme, _)) = clean.split_once(':')
        && scheme.len() > 1
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    // `~/x` is the home folder, not a workspace folder named "~".
    if clean.is_empty() || clean.starts_with('~') {
        return None;
    }
    let mut rest = clean.replace('\\', "/");
    if is_absolute_link_path(&rest) {
        let root = workspace_folder?.to_str()?.replace('\\', "/");
        let root = root.trim_end_matches('/');
        if root.is_empty() || (rest != root && !rest.starts_with(&format!("{root}/"))) {
            return None;
        }
        rest = rest[root.len()..].to_owned();
    } else {
        workspace_folder?;
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    // The folder itself is not a file the Files panel can open.
    (!segments.is_empty()).then(|| segments.join("/"))
}

/// Returns `true` when `text` is an allowed http/https URL or a file inside the workspace.
pub fn can_activate_terminal_link(text: &str, workspace_folder: Option<&Path>) -> bool {
    if is_terminal_url(text) {
        return crate::links::parse_external(text).is_some();
    }
    resolve_terminal_file_link(text, workspace_folder).is_some()
}

/// Opens an explicitly clicked terminal link: web URLs go through the app's link opener for the
/// terminal's workspace (`linkOpener.openLink`), which keeps the saved link preference; workspace
/// files open in the Environment Files panel (TS `openInFiles`). Local paths never
/// reach the system opener. Never auto-called.
pub fn open_terminal_link(s: &mut App, text: &str, tx: &mut Tx) -> Result<(), String> {
    let mods = tx.mods();
    open_terminal_link_with(s, text, mods, tx)
}

/// [`open_terminal_link`] for a click that held `mods`: the held key flips the saved link choice.
pub fn open_terminal_link_with(s: &mut App, text: &str, mods: Mods, tx: &mut Tx) -> Result<(), String> {
    if is_terminal_url(text) {
        let options = aiden_browser::link_opener::OpenLinkOptions {
            modifiers: aiden_browser::link_routing::LinkModifiers {
                meta_key: mods.cmd || mods.logo,
                ctrl_key: mods.ctrl,
            },
            workspace_id: active_workspace_info(s).map(|(id, _, _)| id),
            ..Default::default()
        };
        return aiden_feature_transcript::link_open::open_link(s, text, options, tx)
            .then_some(())
            .ok_or_else(|| "Aiden only opens web and email links.".to_owned());
    }
    let folder = active_workspace_info(s).map(|(_, _, cwd)| cwd);
    let relative = resolve_terminal_file_link(text, folder.as_deref())
        .ok_or_else(|| "Aiden can only open files inside this workspace.".to_owned())?;
    s.show_environment_tools(aiden_shell::host::TopBarToolTab::Files, None, None, tx);
    s.open_workspace_file(&relative, tx);
    Ok(())
}

/// The activatable link at a visible cell of `pane_id`, refusing links cut off at the viewport.
fn link_at_cell(s: &App, pane_id: usize, col: usize, row: usize) -> Option<TerminalLinkWithRange> {
    let folder = active_workspace_info(s).map(|(_, _, cwd)| cwd);
    s.terminal.pane_by_id(pane_id).and_then(|pane| {
        pane.with_screen(|vt| {
            let lines = vt.visible_rows();
            terminal_link_at_viewport_position(&lines, vt.viewport_head_continues_above(), row, col, |text| {
                can_activate_terminal_link(text, folder.as_deref())
            })
        })
    })
}

/// Whether `mods` ask a click to open the link under it.
fn link_gesture(s: &App, mods: Mods) -> bool {
    let mac = s.env.platform == Platform::MacOs;
    is_terminal_link_pointer_gesture(mac, if mac { mods.cmd } else { mods.logo }, mods.ctrl)
}

fn active_cursor_should_blink(s: &App) -> bool {
    if !s.terminal.is_open()
        || s.terminal.is_closing()
        || s.terminal.find.open
        || s.terminal.context_menu.is_some()
        || s.terminal.pending_close.is_some()
    {
        return false;
    }
    let Some(active_id) = s.terminal.active_pane_id else { return false };
    let Some(pane) = s.terminal.pane_by_id(active_id) else { return false };
    let (blinking, visible) = pane.with_screen(|vt| (vt.is_cursor_blinking(), vt.is_cursor_visible()));
    let focused = s.terminal.input_focused && s.terminal.window_active;
    should_blink_terminal_cursor(focused, blinking, visible, s.applied.reduce_motion)
}

/// Returns how long until the next cursor blink toggle, drag scroll or hidden tab to detach, if any.
pub fn next_wake_delay(s: &App) -> Option<Duration> {
    let now_ms = s.now();
    let autoscroll = s
        .terminal
        .selection_drag
        .and_then(|(_, drag)| drag.wake_in_ms(now_ms))
        .map(|ms| Duration::from_millis(u64::try_from(ms).unwrap_or_default()));
    let detach = s.terminal.row_caches.borrow().wake_in_ms(now_ms).and_then(|ms| u64::try_from(ms).ok());
    let other = autoscroll.into_iter().chain(detach.map(Duration::from_millis)).min();
    if !active_cursor_should_blink(s) {
        return other;
    }
    let elapsed = (now_ms - s.terminal.cursor_blink_anchor_ms).max(0);
    let remaining = (CURSOR_BLINK_MS - (elapsed % CURSOR_BLINK_MS)).clamp(1, CURSOR_BLINK_MS);
    let blink = Duration::from_millis(remaining as u64);
    Some(other.map_or(blink, |other| other.min(blink)))
}

/// Syncs `s.terminal.find` when the find bar's `TextEdit` changed.
fn sync_find_query(s: &mut App) -> bool {
    if !s.terminal.find.open {
        return false;
    }
    let text = s.terminal.find_edit.text.clone();
    if s.terminal.find.query == text {
        return false;
    }
    let (pane, find) = s.terminal.active_pane_and_find_mut();
    if let Some(pane) = pane {
        pane.with_screen_mut(|vt| find.set_query(text, vt));
    } else {
        find.query = text;
        find.matches.clear();
        find.active_index = None;
    }
    s.terminal.find_epoch = s.terminal.find_epoch.wrapping_add(1);
    true
}

/// Polls the terminal drawer's closing animation, DEC 2026 synchronized output deadlines,
/// cursor blink phase (respecting reduced-motion), and find query sync,
/// and picks up PTY output and foreground program changes (read off the UI thread by each
/// session). Returns `true` only when visible terminal state changed, so an idle terminal never
/// re-renders. Each session wakes the app on output, on a changed foreground program, and at an
/// open synchronized redraw's timeout.
pub fn poll(s: &mut App) -> bool {
    let mut changed = false;
    // A menu closed by hiding, moving or closing its terminal gives back its layer.
    if s.terminal.context_menu.is_none() && s.terminal.menu_state.open {
        s.terminal.menu_state.set_open(&mut s.shell.layers, false, false);
    }
    if let DrawerPhase::Closing { until_ms } = s.terminal.phase
        && s.now() >= until_ms
    {
        s.terminal.phase = DrawerPhase::Closed;
        changed = true;
    }

    let mut fallback_shells = Vec::new();
    for pane in &mut s.terminal.panes {
        if pane.take_opened() {
            aiden_analytics::report::report_analytics_event("terminal_opened", None);
            if pane.preferred_shell_skipped {
                fallback_shells.push(pane.resolved_shell.clone());
            }
        }
    }
    for shell in fallback_shells {
        let notice =
            format!("Used {shell} because $SHELL was unavailable. Check your shell preference if this is unexpected.");
        s.toast_now(crate::app::ToastKind::Info, &notice, None);
        changed = true;
    }

    let now_ms = s.now();
    if let Some((pane_id, mut drag)) = s.terminal.selection_drag
        && drag.wake_in_ms(now_ms) == Some(0)
    {
        match s.terminal.pane_by_id_mut(pane_id) {
            Some(pane) => {
                changed |= pane.with_screen_mut(|vt| drag.tick(vt, now_ms));
                s.terminal.selection_drag = Some((pane_id, drag));
            }
            None => s.terminal.selection_drag = None,
        }
    }

    let real_now_ms = s.terminal.clock.now_ms();
    for pane in &s.terminal.panes {
        if pane.tick_sync(real_now_ms) {
            changed = true;
        }
    }

    let total_rev: u64 = s.terminal.panes.iter().map(LocalPty::take_revision).sum();
    if total_rev != s.terminal.last_seen_revision {
        s.terminal.last_seen_revision = total_rev;
        let now_ms = s.now();
        s.terminal.reset_cursor_blink(now_ms);
        if s.terminal.find.open {
            let (pane, find) = s.terminal.active_pane_and_find_mut();
            if let Some(pane) = pane {
                pane.with_screen_mut(|vt| find.refresh(vt));
                s.terminal.find_epoch = s.terminal.find_epoch.wrapping_add(1);
            }
        }
        changed = true;
    }

    if sync_find_query(s) {
        changed = true;
    }

    // Tabs hidden for long give back their drawn rows and spare buffers.
    let shown = if s.terminal.is_visible() { s.terminal.visible_pane_ids() } else { Vec::new() };
    let tabs = s.terminal.panes.iter().map(|pane| (pane.id, shown.contains(&pane.id)));
    let detached = s.terminal.row_caches.borrow_mut().sweep(tabs, now_ms);
    s.terminal.panes.iter().filter(|pane| detached.contains(&pane.id)).for_each(LocalPty::release_spare_memory);

    // Cursor blink: steady (always on) when reduced-motion is enabled, unfocused, or not blinking.
    if active_cursor_should_blink(s) {
        let now_ms = s.now();
        let elapsed = (now_ms - s.terminal.cursor_blink_anchor_ms).max(0);
        let phase_on = (elapsed / CURSOR_BLINK_MS) % 2 == 0;
        if phase_on != s.terminal.cursor_on {
            s.terminal.cursor_on = phase_on;
            s.terminal.cursor_blink_epoch = s.terminal.cursor_blink_epoch.wrapping_add(1);
            changed = true;
        }
    } else if !s.terminal.cursor_on {
        s.terminal.cursor_on = true;
        s.terminal.cursor_blink_epoch = s.terminal.cursor_blink_epoch.wrapping_add(1);
        changed = true;
    }

    changed
}

/// Opens the terminal drawer for the active workspace, spawning its first PTY if needed.
pub fn open(s: &mut App, tx: &mut Tx) {
    let Some(ctx) = spawn_ctx(s) else { return };
    s.terminal.ensure_pane(&ctx);
    s.terminal.phase = DrawerPhase::Open;
    let now_ms = s.now();
    s.terminal.reset_cursor_blink(now_ms);
    if s.terminal.placement == TerminalPlacement::Side {
        s.open_environment_terminal_tab(tx);
    }
    tx.focus(TERMINAL_INPUT_KEY, false);
}

/// Hides the terminal drawer (shells keep running, as in TS).
pub fn close(s: &mut App, tx: &mut Tx) {
    if !s.terminal.is_open() {
        return;
    }
    s.terminal.context_menu = None;
    s.terminal.hovered_link = None;
    s.terminal.find.close();
    if tx.focus_within(TERMINAL_DRAWER_KEY) {
        tx.focus(TERMINAL_TOGGLE_KEY, tx.focus_visible());
    }
    if s.terminal.placement == TerminalPlacement::Side {
        s.terminal.phase = DrawerPhase::Closed;
        s.close_environment_terminal_tab(tx);
        return;
    }
    if s.applied.reduce_motion {
        s.terminal.phase = DrawerPhase::Closed;
    } else {
        s.terminal.phase = DrawerPhase::Closing { until_ms: s.now() + CLOSE_ANIMATION_MS };
    }
}

/// Toggles the terminal drawer open/closed.
pub fn toggle(s: &mut App, tx: &mut Tx) {
    if s.terminal.placement == TerminalPlacement::Side {
        let side_showing = s.terminal.is_open() && s.is_environment_terminal_tab_showing();
        if side_showing {
            close(s, tx);
        } else {
            open(s, tx);
        }
        return;
    }
    if s.terminal.is_open() {
        close(s, tx);
    } else {
        open(s, tx);
    }
}

/// Moves the terminal between bottom drawer and Environment side panel, keeping the exact same
/// live sessions and VT screens.
pub fn move_to(s: &mut App, next: TerminalPlacement, tx: &mut Tx) {
    s.terminal.context_menu = None;
    s.terminal.placement = next;
    s.terminal.phase = DrawerPhase::Open;
    if s.terminal.panes.is_empty()
        && let Some(ctx) = spawn_ctx(s)
    {
        s.terminal.ensure_pane(&ctx);
    }
    match next {
        TerminalPlacement::Side => {
            s.open_environment_terminal_tab(tx);
        }
        TerminalPlacement::Bottom => {
            s.close_environment_terminal_tab(tx);
        }
    }
    tx.focus(TERMINAL_INPUT_KEY, false);
}

/// Called by Environment panel when the user picks "Terminal" from the New tab launcher.
pub fn reveal_in_side_panel(s: &mut App, tx: &mut Tx) {
    s.terminal.placement = TerminalPlacement::Side;
    s.terminal.phase = DrawerPhase::Open;
    if s.terminal.panes.is_empty()
        && let Some(ctx) = spawn_ctx(s)
    {
        s.terminal.ensure_pane(&ctx);
    }
    tx.focus(TERMINAL_INPUT_KEY, false);
}

/// `ev` as the terminal's encoder takes it, or `None` for keys a terminal has no name for.
/// `Mods::cmd` is the platform's primary modifier, so off macOS it only repeats Ctrl.
fn key_press<'a>(ev: &'a KeyEvent, mac: bool, buf: &'a mut [u8; 4]) -> Option<KeyPress<'a>> {
    let key = match &ev.key {
        Key::Text(text) => text.as_str(),
        Key::Command(c) => c.encode_utf8(buf),
        Key::Enter => "Enter",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Tab => "Tab",
        Key::Escape => "Escape",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::Insert => "Insert",
        Key::Function(n) => FUNCTION_KEYS.get(usize::from(*n).checked_sub(1)?)?,
        _ => return None,
    };
    let composed = matches!(ev.key, Key::Text(_)) && ev.mods.ctrl && ev.mods.alt && !mac;
    Some(KeyPress {
        key,
        shift: ev.mods.shift,
        // Ctrl+Alt with text is AltGr, which only chose the character.
        ctrl: ev.mods.ctrl && !composed,
        alt: ev.mods.alt && !composed,
        meta: if mac { ev.mods.cmd || ev.mods.logo } else { ev.mods.logo },
    })
}

const FUNCTION_KEYS: [&str; 12] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"];

fn handle_terminal_key(s: &mut App, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if !s.terminal.is_open() {
        return false;
    }
    // Area navigation (F6 / Shift+F6) runs before the terminal consumes a key.
    if matches!(ev.key, Key::Function(6)) && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd {
        return false;
    }
    let mac = s.env.platform == Platform::MacOs;
    let primary_mod = if mac { ev.mods.cmd && !ev.mods.ctrl } else { ev.mods.ctrl && !ev.mods.logo };

    // Find shortcut (`Cmd+F` on macOS, `Ctrl+Shift+F` elsewhere) — opens find bar and focuses input.
    let is_find = match &ev.key {
        Key::Command(c) if c.eq_ignore_ascii_case(&'f') && !ev.mods.alt => {
            if mac {
                !ev.mods.shift
            } else {
                ev.mods.shift
            }
        }
        Key::Text(t) if t.eq_ignore_ascii_case("f") && primary_mod && !ev.mods.alt => {
            if mac {
                !ev.mods.shift
            } else {
                ev.mods.shift
            }
        }
        _ => false,
    };
    if is_find {
        let (pane, find) = s.terminal.active_pane_and_find_mut();
        if let Some(pane) = pane {
            pane.with_screen_mut(|vt| find.open(vt));
        } else {
            find.open = true;
        }
        s.terminal.find_epoch = s.terminal.find_epoch.wrapping_add(1);
        _tx.focus(TERMINAL_FIND_INPUT_KEY, true);
        return true;
    }

    // Prompt mark navigation (`Cmd+Up/Down` on macOS, `Ctrl+Shift+Up/Down` elsewhere).
    let is_prompt_nav = if mac {
        ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift
    } else {
        ev.mods.ctrl && ev.mods.shift && !ev.mods.logo && !ev.mods.alt
    } && matches!(ev.key, Key::Up | Key::Down);
    if is_prompt_nav && let Some(pane) = s.terminal.active_pane_mut() {
        let handled = pane.with_screen_mut(|vt| match ev.key {
            Key::Up => vt.jump_to_prev_prompt(),
            Key::Down => vt.jump_to_next_prompt(),
            _ => false,
        });
        if handled {
            return true;
        }
    }

    // Select All shortcut (`Meta+A` on macOS, `Ctrl+Shift+A` elsewhere) — never sent to shell.
    let is_select_all = match &ev.key {
        Key::Command(c) if c.eq_ignore_ascii_case(&'a') && !ev.mods.alt => {
            if mac {
                !ev.mods.shift
            } else {
                ev.mods.shift
            }
        }
        Key::Text(t) if t.eq_ignore_ascii_case("a") && primary_mod && !ev.mods.alt => {
            if mac {
                !ev.mods.shift
            } else {
                ev.mods.shift
            }
        }
        _ => false,
    };
    if is_select_all {
        if let Some(pane) = s.terminal.active_pane_mut() {
            pane.with_screen_mut(|vt| {
                vt.select_all();
            });
        }
        return true;
    }

    // Scrollback keys (`Shift+PageUp/PageDown`, `Meta/Ctrl+Shift+Home/End`) — never sent to shell.
    let page_history = ev.mods.shift
        && !ev.mods.alt
        && !ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.logo
        && matches!(ev.key, Key::PageUp | Key::PageDown);
    let jump_history = ev.mods.shift && !ev.mods.alt && primary_mod && matches!(ev.key, Key::Home | Key::End);
    if (page_history || jump_history)
        && let Some(pane) = s.terminal.active_pane_mut()
    {
        let handled = pane.with_screen_mut(|vt| {
            if vt.is_alternate_screen() {
                return false;
            }
            match ev.key {
                Key::PageUp => {
                    vt.scroll_page_up();
                    true
                }
                Key::PageDown => {
                    vt.scroll_page_down();
                    true
                }
                Key::Home => {
                    vt.scroll_to_top();
                    true
                }
                Key::End => {
                    vt.scroll_to_bottom();
                    true
                }
                _ => false,
            }
        });
        if handled {
            return true;
        }
    }

    let mut typed = [0; 4];
    let Some(press) = key_press(ev, mac, &mut typed) else { return false };
    // Copy takes the selection; without one, Ctrl+C is the shell's interrupt and Cmd+C nothing.
    if is_terminal_copy_shortcut(&press, s.env.platform)
        && let Some(pane) = s.terminal.active_pane_mut()
    {
        let text = pane.with_screen(|vt| vt.selection_text());
        if !text.is_empty() {
            _tx.copy(text);
            // Off macOS the next Ctrl+C must reach the shell; the Shift chord only ever copies.
            if !mac && !press.shift {
                pane.with_screen_mut(|vt| vt.clear_selection());
            }
            return true;
        }
    }
    if is_terminal_paste_shortcut(&press, s.env.platform) {
        if let Some(pane_id) = s.terminal.active_pane_id {
            paste_clipboard_into(pane_id, _tx);
        }
        return true;
    }
    if is_terminal_host_reserved_shortcut(&press) {
        // With nothing selected Cmd+C still belongs to the terminal; other chords stay the app's.
        return mac && press.key == "c";
    }
    // A chord the app runs from inside the terminal (Ctrl+` hides it) is not the shell's.
    if crate::commands::command_for_key(s, ev, _tx).is_some() {
        return false;
    }
    let bytes = match &ev.key {
        // An input method commits whole words, which are text and not a key.
        Key::Text(text) if text.chars().nth(1).is_some() => text.as_bytes().to_vec(),
        _ => s.terminal.active_pane_mut().map_or_else(Vec::new, |pane| pane.with_screen(|vt| vt.encode_key(&press))),
    };
    if bytes.is_empty() {
        return false;
    }
    let now_ms = s.now();
    s.terminal.reset_cursor_blink(now_ms);
    let Some(pane) = s.terminal.active_pane_mut() else { return false };
    pane.with_screen_mut(|vt| {
        vt.scroll_to_bottom();
    });
    pane.write_input(&bytes);
    true
}

/// Reads the clipboard and pastes its text into `pane_id` (`pasteFromClipboard`).
fn paste_clipboard_into(pane_id: usize, tx: &mut Tx) {
    tx.read_clipboard(move |s: &mut App, content, tx| {
        let text = content.text();
        if text.is_empty() {
            return;
        }
        if let Some(pane) = s.terminal.pane_by_id_mut(pane_id) {
            pane.with_screen_mut(|vt| {
                vt.scroll_to_bottom();
            });
            pane.paste(text);
        }
        tx.focus(TERMINAL_INPUT_KEY, false);
    });
}

impl TerminalHost for App {
    fn terminal_select_pane(&mut self, pane_id: usize, tx: &mut Tx) {
        if self.terminal.pane_by_id(pane_id).is_some() {
            self.terminal.active_pane_id = Some(pane_id);
            if !self.terminal.layout_ids.contains(&pane_id) {
                self.terminal.layout_ids = vec![pane_id];
                self.terminal.split_direction = SplitDirection::Single;
            }
            tx.focus(TERMINAL_INPUT_KEY, false);
        }
    }

    fn terminal_new_tab(&mut self, tx: &mut Tx) {
        let Some(ctx) = spawn_ctx(self) else { return };
        if let Err(error) = self.terminal.admit_session() {
            self.toast_error_now(&error, None);
            return;
        }
        self.terminal.new_tab_pane(&ctx);
        self.terminal.phase = DrawerPhase::Open;
        tx.focus(TERMINAL_INPUT_KEY, false);
    }

    fn terminal_request_close_pane(&mut self, pane_id: usize, label: String, _tx: &mut Tx) {
        // NOTE V7-6: another click while this tab's question is open neither asks again nor
        // closes the tab under it (its program may have ended since).
        if self.terminal.pending_close.as_ref().is_some_and(|pending| pending.pane_id == pane_id) {
            return;
        }
        let fg = self.terminal.pane_by_id_mut(pane_id).and_then(LocalPty::check_foreground_command_now);
        if let Some(command) = fg {
            self.terminal.pending_close = Some(PendingClose { pane_id, label, command });
            self.terminal.close_dialog_state = DialogState::new();
            self.terminal
                .close_dialog_state
                .open(&mut self.shell.layers, Some(&format!("terminal-close-tab-{pane_id}")));
        } else {
            self.terminal.close_pane_immediately(pane_id);
        }
    }

    fn terminal_confirm_close(&mut self, _tx: &mut Tx) {
        if let Some(pending) = self.terminal.pending_close.take() {
            self.terminal.close_dialog_state.close(&mut self.shell.layers);
            self.terminal.close_pane_immediately(pending.pane_id);
        }
    }

    fn terminal_dismiss_close(&mut self, _tx: &mut Tx) {
        self.terminal.pending_close = None;
        self.terminal.close_dialog_state.close(&mut self.shell.layers);
    }

    fn terminal_split(&mut self, direction: SplitDirection, tx: &mut Tx) {
        let Some(ctx) = spawn_ctx(self) else { return };
        if let Err(error) = self.terminal.admit_session() {
            self.toast_error_now(&error, None);
            return;
        }
        self.terminal.split_pane(direction, &ctx);
        tx.focus(TERMINAL_INPUT_KEY, false);
    }

    fn terminal_clear_active(&mut self, _tx: &mut Tx) {
        if let Some(pane) = self.terminal.active_pane_mut() {
            pane.with_screen_mut(|vt| vt.clear_view());
        }
    }

    fn terminal_move_placement(&mut self, next: TerminalPlacement, tx: &mut Tx) {
        move_to(self, next, tx);
    }

    fn terminal_hide(&mut self, tx: &mut Tx) {
        close(self, tx);
    }

    fn terminal_handle_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        handle_terminal_key(self, ev, tx)
    }

    fn terminal_open_context_menu(&mut self, pane_id: usize, x: f32, y: f32, tx: &mut Tx) {
        let Some(pane) = self.terminal.pane_by_id(pane_id) else { return };
        let (mouse_tracking, has_selection) = pane.with_screen(|vt| (vt.is_mouse_tracking(), vt.has_selection()));
        // A terminal program that reports the mouse keeps right-click (`surface.ts:1426`).
        if mouse_tracking {
            self.terminal.context_menu = None;
            return;
        }
        self.terminal.context_menu = Some(ContextMenuState { pane_id, x, y, has_selection, highlighted: None });
        self.terminal.menu_state.set_open(&mut self.shell.layers, true, false);
        tx.focus_when_shown(TERMINAL_CONTEXT_MENU_KEY, false);
    }

    fn terminal_close_context_menu(&mut self, _tx: &mut Tx) {
        if self.terminal.context_menu.take().is_some() {
            self.terminal.menu_state.set_open(&mut self.shell.layers, false, false);
        }
    }

    fn terminal_menu_select(&mut self, id: &str, tx: &mut Tx) {
        let Some(menu) = self.terminal.context_menu else { return };
        self.terminal_close_context_menu(tx);
        let pane_id = menu.pane_id;
        match id {
            MENU_ADD_TO_CHAT => self.terminal_add_selection_to_chat(pane_id, tx),
            MENU_COPY => {
                self.terminal_copy_selection(pane_id, tx);
                tx.focus(TERMINAL_INPUT_KEY, false);
            }
            MENU_PASTE => self.terminal_paste(pane_id, tx),
            MENU_SELECT_ALL => self.terminal_select_all(pane_id, tx),
            _ => {}
        }
    }

    fn terminal_menu_highlight(&mut self, row: Option<usize>) {
        self.terminal.menu_state.hover(row);
    }

    fn terminal_menu_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(menu) = self.terminal.context_menu else { return false };
        let entries = context_menu_entries(menu.has_selection);
        let rows = MenuNav::of(&entries);
        match self.terminal.menu_state.key(&mut self.shell.layers, &ev.key, &rows) {
            MenuKey::Ignored => false,
            MenuKey::Moved | MenuKey::Kept => true,
            MenuKey::Activate(i) => {
                if let Some(aiden_ui::components::overlay::MenuEntry::Item(item)) = entries.get(i) {
                    let id = item.id.clone();
                    self.terminal_menu_select(&id, tx);
                }
                true
            }
            MenuKey::Closed => {
                self.terminal_close_context_menu(tx);
                tx.focus(TERMINAL_INPUT_KEY, true);
                true
            }
        }
    }

    fn terminal_resize_pane(&mut self, pane_id: usize, width: f32, height: f32, _tx: &mut Tx) {
        // Whole cells that fit the laid-out screen (`fitTerminal`); the core clamps to 20–500 x 4–300.
        let cols = (width / DEFAULT_CELL_W).floor().clamp(1.0, f32::from(u16::MAX)) as u16;
        let rows = (height / DEFAULT_CELL_H).floor().clamp(1.0, f32::from(u16::MAX)) as u16;
        if let Some(pane) = self.terminal.pane_by_id_mut(pane_id) {
            pane.resize(cols, rows);
        }
    }

    fn terminal_select_all(&mut self, pane_id: usize, tx: &mut Tx) {
        if let Some(pane) = self.terminal.pane_by_id_mut(pane_id) {
            pane.with_screen_mut(|vt| {
                vt.select_all();
            });
            tx.focus(TERMINAL_INPUT_KEY, false);
        }
    }

    fn terminal_copy_selection(&mut self, pane_id: usize, tx: &mut Tx) {
        let label = self.terminal.label_for_pane(pane_id);
        let text = self
            .terminal
            .pane_by_id(pane_id)
            .and_then(|p| p.with_screen(|vt| vt.selected_context(&label)))
            .map(|c| c.text);
        if let Some(text) = text {
            tx.copy(text);
        }
    }

    fn terminal_paste(&mut self, pane_id: usize, tx: &mut Tx) {
        if self.terminal.pane_by_id(pane_id).is_some() {
            tx.focus(TERMINAL_INPUT_KEY, false);
            paste_clipboard_into(pane_id, tx);
        }
    }

    fn terminal_add_selection_to_chat(&mut self, pane_id: usize, tx: &mut Tx) {
        let label = self.terminal.label_for_pane(pane_id);
        let Some(sel) = self.terminal.pane_by_id(pane_id).and_then(|p| p.with_screen(|vt| vt.selected_context(&label)))
        else {
            return;
        };
        let Some(attachment) = terminal_context_attachment(&sel, &self.composer.attachments, self.env.ids.uuid())
        else {
            self.toast_now(crate::app::ToastKind::Info, aiden_terminal::TERMINAL_CONTEXT_UNAVAILABLE, None);
            return;
        };
        self.composer.attachments.push(attachment);
        if let Some(pane) = self.terminal.pane_by_id_mut(pane_id) {
            pane.with_screen_mut(|vt| vt.clear_selection());
        }
        tx.focus(crate::view::COMPOSER_INPUT_KEY, false);
    }

    fn terminal_resize_drag_lens() -> DragLens<Self> {
        |app: &mut App| &mut app.terminal.resize_drag
    }

    fn terminal_resize_event(&mut self, event: ResizeEvent, tx: &mut Tx) {
        let win_h = self.viewport().1;
        match event {
            ResizeEvent::Resize(next) => {
                self.terminal.height = clamp_drawer_height(next, win_h);
            }
            ResizeEvent::Commit(next) => {
                let settled = clamp_drawer_height(next, win_h);
                self.terminal.height = settled;
                crate::ui_state::persist(self, TERMINAL_HEIGHT_STORAGE_KEY, &(settled as i32).to_string());
            }
            ResizeEvent::ToggleCollapse => {
                close(self, tx);
            }
            ResizeEvent::Resizing(_) => {}
        }
    }

    fn terminal_find_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.terminal.find_edit
    }

    fn terminal_find_changed(&mut self, _tx: &mut Tx) {
        sync_find_query(self);
    }

    fn terminal_find_next(&mut self, _tx: &mut Tx) {
        sync_find_query(self);
        let (pane, find) = self.terminal.active_pane_and_find_mut();
        if let Some(pane) = pane {
            pane.with_screen_mut(|vt| {
                find.next(vt);
            });
            self.terminal.find_epoch = self.terminal.find_epoch.wrapping_add(1);
        }
    }

    fn terminal_find_prev(&mut self, _tx: &mut Tx) {
        sync_find_query(self);
        let (pane, find) = self.terminal.active_pane_and_find_mut();
        if let Some(pane) = pane {
            pane.with_screen_mut(|vt| {
                find.prev(vt);
            });
            self.terminal.find_epoch = self.terminal.find_epoch.wrapping_add(1);
        }
    }

    fn terminal_find_close(&mut self, tx: &mut Tx) {
        self.terminal.find.close();
        self.terminal.find_epoch = self.terminal.find_epoch.wrapping_add(1);
        let now_ms = self.now();
        self.terminal.reset_cursor_blink(now_ms);
        tx.focus(TERMINAL_INPUT_KEY, false);
    }

    fn terminal_click_cell(&mut self, pane_id: usize, col: usize, row: usize, mods: Mods, tx: &mut Tx) {
        if !link_gesture(self, mods) {
            return;
        }
        if let Some(link) = link_at_cell(self, pane_id, col, row)
            && let Err(err) = open_terminal_link_with(self, &link.text, mods, tx)
        {
            self.toast_error_now(&err, None);
        }
    }

    fn terminal_select_drag(&mut self, pane_id: usize, drag: TerminalSelectDrag, tx: &mut Tx) {
        let now_ms = self.now();
        match drag {
            TerminalSelectDrag::Begin { pointer, clicks } => {
                self.terminal.selection_drag = None;
                if link_gesture(self, tx.mods()) {
                    return;
                }
                let drag = self
                    .terminal
                    .pane_by_id_mut(pane_id)
                    .map(|pane| pane.with_screen_mut(|vt| SelectionDrag::begin(vt, pointer, clicks)));
                self.terminal.selection_drag = drag.map(|drag| (pane_id, drag));
            }
            TerminalSelectDrag::Move(pointer) => {
                let Some((id, mut drag)) = self.terminal.selection_drag else { return };
                if let Some(pane) = self.terminal.pane_by_id_mut(id) {
                    pane.with_screen_mut(|vt| drag.move_to(vt, pointer, now_ms));
                    self.terminal.selection_drag = Some((id, drag));
                }
            }
            TerminalSelectDrag::End => {
                let Some((id, drag)) = self.terminal.selection_drag.take() else { return };
                if let Some(pane) = self.terminal.pane_by_id_mut(id) {
                    pane.with_screen_mut(|vt| drag.end(vt));
                }
            }
        }
    }

    fn terminal_hover_cell(&mut self, pane_id: usize, cell: Option<(usize, usize)>, mods: Mods) {
        let next = if link_gesture(self, mods)
            && let Some((col, row)) = cell
        {
            link_at_cell(self, pane_id, col, row).map(|link| (pane_id, link))
        } else {
            None
        };
        if self.terminal.hovered_link != next {
            self.terminal.hovered_link = next;
            self.terminal.hovered_link_epoch = self.terminal.hovered_link_epoch.wrapping_add(1);
        }
    }
}

fn build_drawer_props(s: &App, code_style: rune::TextStyle) -> Option<TerminalDrawerProps<'_>> {
    let can_open = active_workspace_info(s).is_some();
    if !can_open {
        return None;
    }
    let tabs: Vec<(usize, String, Option<String>)> = s
        .terminal
        .panes
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, format!("Terminal {}", i + 1), p.foreground_command()))
        .collect();

    let colors =
        TerminalColors::from_cascade(aiden_theme::statics::Cascade::applied(s.applied.scheme, &s.applied.tokens));
    let visible_ids = s.terminal.visible_pane_ids();
    let mut caches = s.terminal.row_caches.borrow_mut();
    let panes: Vec<TerminalPaneView> = visible_ids
        .into_iter()
        .filter_map(|id| {
            let pane = s.terminal.pane_by_id(id)?;
            let label = s.terminal.label_for_pane(id);
            let fg = pane.foreground_command();
            let is_active = s.terminal.active_pane_id == Some(id);
            let cursor_on = if is_active { s.terminal.cursor_on } else { true };
            let find_matches =
                if is_active && s.terminal.find.open { s.terminal.find.matches.clone() } else { Vec::new() };
            let active_find_match =
                if is_active && s.terminal.find.open { s.terminal.find.active_match() } else { None };
            let hovered_link =
                s.terminal.hovered_link.as_ref().filter(|(pid, _)| *pid == id).map(|(_, link)| link.range);
            let hovered_link_cursor = hovered_link.is_some();
            let cache_rev = pane
                .revision()
                .wrapping_mul(31)
                .wrapping_add(if is_active { s.terminal.cursor_blink_epoch } else { 0 })
                .wrapping_mul(31)
                .wrapping_add(if is_active { s.terminal.find_epoch } else { 0 })
                .wrapping_mul(31)
                .wrapping_add(s.terminal.hovered_link_epoch);
            let rows = caches.tab(id).rows(cache_rev, &colors, code_style, || {
                pane.with_screen(|vt| GridSource {
                    lines: vt.visible_rows(),
                    first_abs_row: vt.scrollback_len().saturating_sub(vt.viewport_offset()),
                    selection: vt.selection(),
                    cursor: cursor_on.then(|| vt.visible_cursor()).flatten(),
                    find_matches: find_matches.clone(),
                    active_find_match,
                    hovered_link,
                })
            });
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
                    id,
                    label,
                    foreground_command: fg,
                    cols: vt.cols(),
                    rows,
                    visible_cursor: cursor_on.then(|| vt.visible_cursor()).flatten(),
                    visible_text: vt.visible_text(),
                    first_abs_row,
                    selection: vt.selection(),
                    selection_action_visible: vt.selection_action_visible(),
                    is_mouse_tracking: vt.is_mouse_tracking(),
                    visible_marks,
                    hovered_link_cursor,
                }
            });
            Some(view)
        })
        .collect();
    drop(caches);

    let hide_shortcut = s.bindings().get(aiden_keymap::CommandId::TerminalToggle).map(|binding| {
        let platform = aiden_keymap::accelerator::KeyboardPlatform::from_host(s.env.platform);
        aiden_keymap::accelerator::pretty_accelerator_for_platform(Some(binding), platform)
    });
    let window_height = s.viewport().1.max(MIN_DRAWER_HEIGHT + MIN_CHAT_HEIGHT);
    let clamped_height = clamp_drawer_height(s.terminal.height, window_height);
    Some(TerminalDrawerProps {
        placement: s.terminal.placement,
        colors,
        hide_shortcut,
        height: clamped_height,
        window_height,
        closing: s.terminal.is_closing(),
        can_open,
        split_direction: s.terminal.split_direction,
        tabs,
        panes,
        active_pane_id: s.terminal.active_pane_id,
        find: TerminalFindProps {
            open: s.terminal.find.open,
            edit: &s.terminal.find_edit,
            match_count_label: s.terminal.find.match_count_label(),
            has_matches: !s.terminal.find.matches.is_empty(),
        },
    })
}

/// Renders the bottom terminal drawer when docked at the bottom.
pub fn drawer(s: &App) -> Option<El> {
    if !s.terminal.is_visible() || s.terminal.placement != TerminalPlacement::Bottom {
        return None;
    }
    let (p, t, m) = kit(s);
    let props = build_drawer_props(s, t.code)?;
    Some(terminal_drawer::<App>(props, &p, &t, &m))
}

/// Renders the terminal drawer inside the Environment side panel when docked to the side.
pub fn side_drawer(s: &App) -> Option<El> {
    if !s.terminal.is_open() || s.terminal.placement != TerminalPlacement::Side {
        return None;
    }
    let (p, t, m) = kit(s);
    let props = build_drawer_props(s, t.code)?;
    Some(terminal_drawer::<App>(props, &p, &t, &m))
}

/// Renders terminal overlays (right-click context menu + close-running alertdialog).
pub fn overlay(s: &App) -> Option<El> {
    let (p, t, m) = kit(s);
    let menu =
        s.terminal.context_menu.map(|m| ContextMenuState { highlighted: s.terminal.menu_state.highlighted, ..m });
    terminal_overlay::<App>(
        menu,
        s.terminal.pending_close.as_ref(),
        &s.terminal.close_dialog_state,
        s.viewport(),
        &p,
        &t,
        &m,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rust-only (`browser-link-routing.ts` `fileRoute` + `workspaceRelativePath`): a terminal
    /// file link opens only as a file inside the workspace; schemes, home paths, paths outside the
    /// folder and `..` escapes never resolve.
    #[test]
    fn terminal_file_links_resolve_only_to_files_inside_the_workspace() {
        let root = Path::new("/work/repo");
        let ws = Some(root);
        assert_eq!(resolve_terminal_file_link("./notes.txt", ws).as_deref(), Some("notes.txt"));
        assert_eq!(resolve_terminal_file_link("src/main.rs:42:7", ws).as_deref(), Some("src/main.rs"));
        assert_eq!(resolve_terminal_file_link("/work/repo/src/lib.rs", ws).as_deref(), Some("src/lib.rs"));
        assert_eq!(resolve_terminal_file_link("src/../Cargo.toml", ws).as_deref(), Some("Cargo.toml"));
        for refused in [
            "../outside.txt",
            "src/../../etc/passwd",
            "/work/repo-other/x.txt",
            "/tmp/evil.command",
            "/Applications/Calculator.app",
            "~/Downloads/run.sh",
            "file:///work/repo/notes.txt",
            "javascript:alert(1)",
            "/work/repo",
            "https://example.com/a",
        ] {
            assert_eq!(resolve_terminal_file_link(refused, ws), None, "{refused}");
        }
        assert_eq!(resolve_terminal_file_link("./notes.txt", None), None, "no workspace, no file links");
        assert!(can_activate_terminal_link("https://example.com/a", ws));
    }
}
