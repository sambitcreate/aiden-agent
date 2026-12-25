//! Quick View docked panel and reorderable cards (`renderer/components/quick-view-section.tsx`,
//! `renderer/lib/quick-view-layout.ts`, `renderer/lib/reorder-draft.ts`, and
//! `renderer/components/environment-panel.tsx`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_composer_core::context_pressure::context_pressure_percent;
use aiden_core::{OpenRequest, Platform};
use aiden_feature_composer::format::{
    ContextMeterPhase, context_meter_phase, context_percent_label, context_state_text,
};
use aiden_git::executable::{ExecPlatform, GitExecutableResolver};
use aiden_git::service::{GitService, GitServiceOptions};
use aiden_icons::lucide;
use aiden_json::{Object, Value};
use aiden_theme::generated::{MOTION, RADII};
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::CLEAR;
use rune::{Cx, Drag, El, Key, KeyEvent, Phase, Tx, col, el, icon, row, text};

use crate::app::App;
use crate::hosts::kit;
use crate::ui_state;

/// Persistence keys in `rust-ui-state.json`.
pub const QUICK_VIEW_OPEN_STORAGE_KEY: &str = "aiden-agent.quick-view.open";
pub const QUICK_VIEW_LAYOUT_STORAGE_KEY: &str = "aiden-agent.quick-view.layout";

/// Element keys. Quick View is one surface: the top bar's toggle opens it and
/// [`crate::environment_ui`] places it; this module draws its cards.
pub const QUICK_VIEW_TOGGLE_KEY: &str = aiden_shell::top_bar::QUICK_VIEW_TOGGLE_KEY;
pub const QUICK_VIEW_PANEL_KEY: &str = crate::environment_ui::QUICK_VIEW_SURFACE_KEY;
pub const QUICK_VIEW_STATUS_KEY: &str = "quick-view-status";
pub const QUICK_VIEW_OPEN_FOLDER_KEY: &str = "quick-view-open-folder";
pub const QV_ROW_OPEN_EDITOR_KEY: &str = "qv-row-open-editor";
pub const QUICK_VIEW_COMPARE_BRANCH_KEY: &str = crate::environment_ui::QV_ROW_COMPARE_KEY;
pub const QUICK_VIEW_CONTEXT_OPEN_KEY: &str = "qv-row-context";
pub const QUICK_VIEW_SUBAGENTS_OPEN_KEY: &str = "qv-subagents-sidebar";
/// The Changes card's Commit or push row, its menu and the Pull request row.
pub const QUICK_VIEW_GIT_ACTION_KEY: &str = "qv-row-commit-push";
pub const QUICK_VIEW_GIT_MENU_KEY: &str = "qv-git-menu";
pub const QUICK_VIEW_PULL_REQUEST_KEY: &str = "qv-row-pull-request";
/// Why the Changes card's Git actions are unavailable (`role="status"`).
pub const QUICK_VIEW_CHANGES_NOTE_KEY: &str = "qv-changes-note";

/// How far past the first and last card a dragged card may travel (`DRAG_OVERSHOOT_PX`).
const DRAG_OVERSHOOT: f32 = 8.0;
/// The gap between cards (`QUICK_VIEW_CARD_GAP_PX`).
const CARD_GAP: f32 = 8.0;

/// Spoken summary of the working tree (`changesSummaryLabel` in `environment-overview.tsx`).
pub fn changes_summary_label(file_count: usize, additions: usize, deletions: usize) -> String {
    if file_count == 0 {
        return "working tree is clean".to_owned();
    }
    let noun = if file_count == 1 { "file" } else { "files" };
    format!("{file_count} {noun}, {additions} known additions, {deletions} known deletions")
}

const GIT_POLL_INTERVAL_MS: i64 = 1_000;

pub use aiden_shell_core::quick_view_layout::{QuickViewLayout, QuickViewSectionId};
use aiden_shell_core::quick_view_layout::{QuickViewVisibility, drag_target_index, quick_view_visible_sections};

/// Active keyboard reorder draft (`ReorderDraft`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReorderDraft {
    pub id: QuickViewSectionId,
    pub original: Vec<QuickViewSectionId>,
    pub order: Vec<QuickViewSectionId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReorderStep {
    Previous,
    Next,
    First,
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReorderMessageKind {
    Pick,
    Move,
    Drop,
    Cancel,
}

fn reorder_message(kind: ReorderMessageKind, label: &str, position: usize, total: usize) -> String {
    let at = format!("position {position} of {total}");
    match kind {
        ReorderMessageKind::Pick => format!("Picked up {label}, {at}."),
        ReorderMessageKind::Move => format!("{label}, {at}."),
        ReorderMessageKind::Drop => format!("Dropped {label} at {at}."),
        ReorderMessageKind::Cancel => format!("Moved {label} back to {at}."),
    }
}

impl ReorderDraft {
    fn pick_up(visible: &[QuickViewSectionId], id: QuickViewSectionId) -> Option<Self> {
        visible.contains(&id).then(|| Self { id, original: visible.to_vec(), order: visible.to_vec() })
    }

    fn move_to(&self, index: usize) -> Self {
        let rest: Vec<QuickViewSectionId> = self.order.iter().copied().filter(|&entry| entry != self.id).collect();
        let at = index.min(rest.len());
        if self.order.get(at) == Some(&self.id) {
            return self.clone();
        }
        let mut order = Vec::with_capacity(self.order.len());
        order.extend_from_slice(&rest[..at]);
        order.push(self.id);
        order.extend_from_slice(&rest[at..]);
        Self { id: self.id, original: self.original.clone(), order }
    }

    fn step(&self, step: ReorderStep) -> Self {
        let index = self.order.iter().position(|&entry| entry == self.id).unwrap_or(0);
        let to = match step {
            ReorderStep::First => 0,
            ReorderStep::Last => self.order.len().saturating_sub(1),
            ReorderStep::Previous => index.saturating_sub(1),
            ReorderStep::Next => (index + 1).min(self.order.len().saturating_sub(1)),
        };
        self.move_to(to)
    }

    fn changed(&self) -> bool {
        self.order != self.original
    }

    fn position(&self, original: bool) -> usize {
        let list = if original { &self.original } else { &self.order };
        list.iter().position(|&entry| entry == self.id).map_or(1, |i| i + 1)
    }
}

/// Active pointer drag state.
#[derive(Clone, Debug)]
struct PointerDrag {
    id: QuickViewSectionId,
    from: usize,
    rects: Vec<(f32, f32)>,
    target: usize,
    /// The card has moved past the threshold (`data-dragging`).
    active: bool,
    /// The card's clamped travel.
    dy: f32,
}

impl PointerDrag {
    /// Clamped travel and the drop target (`travel` in `quick-view-section.tsx`).
    fn travel(&self, dy: f32) -> (f32, usize) {
        let (Some(&(top, height)), Some(&(first, _)), Some(&(last, last_height))) =
            (self.rects.get(self.from), self.rects.first(), self.rects.last())
        else {
            return (0.0, self.from);
        };
        let min = first - top - DRAG_OVERSHOOT;
        let max = last + last_height - (top + height) + DRAG_OVERSHOOT;
        let dy = dy.max(min).min(max);
        (dy, drag_target_index(&self.rects, self.from, dy))
    }

    /// How far the card at `index` is drawn from its slot: the dragged card follows the pointer,
    /// and the cards it passes step aside by its height and the gap (`siblingShift`).
    fn shift(&self, index: usize) -> f32 {
        if !self.active {
            return 0.0;
        }
        if index == self.from {
            return self.dy;
        }
        let step = self.rects.get(self.from).map_or(0.0, |&(_, height)| height) + CARD_GAP;
        if self.from < self.target && index > self.from && index <= self.target {
            -step
        } else if self.target < self.from && index >= self.target && index < self.from {
            step
        } else {
            0.0
        }
    }
}

/// Runtime Quick View state on [`App`].
#[derive(Clone, Debug, Default)]
pub struct QuickViewState {
    pub layout: QuickViewLayout,
    pub draft: Option<ReorderDraft>,
    pub announcement: String,
    drag: Option<PointerDrag>,
    pub git_repo: bool,
    pub git_branch: Option<String>,
    pub git_detached: bool,
    pub git_has_changes: bool,
    /// The open chat has a pull request, so Changes shows even for a clean tree.
    pub has_pull_request: bool,
    /// An open commit or push dialog, or the Git operation it started, keeps the card that owns
    /// it (`changesHeld`), as long as the card was on screen (`changesWasShown`).
    pub changes_held: bool,
    changes_was_shown: bool,
    /// The Commit or push menu.
    pub git_menu_open: bool,
    pub git_menu_highlight: Option<usize>,
    /// The cards the last poll saw, for handing focus on when one leaves.
    last_visible: Vec<QuickViewSectionId>,
    /// `subagentsEnabled` and `subagentRunCount` for the Subagents card.
    pub subagents_enabled: bool,
    pub subagent_run_count: usize,
    git_folder: Option<PathBuf>,
    last_git_poll_ms: i64,
}

impl QuickViewState {
    /// Restores the Quick View card layout from `rust-ui-state.json`.
    pub fn load_from(saved: &Object) -> Self {
        let layout = QuickViewLayout::parse(saved.get(QUICK_VIEW_LAYOUT_STORAGE_KEY).and_then(Value::as_str));
        Self { layout, ..Self::default() }
    }

    /// Whether Quick View was open when the app last saved its UI state.
    pub fn saved_open(saved: &Object) -> bool {
        saved.get(QUICK_VIEW_OPEN_STORAGE_KEY).and_then(Value::as_str).is_some_and(|v| v == "true" || v == "1")
    }

    /// Visible sections in saved order (before any active keyboard reorder draft).
    pub fn visible_sections(&self, has_context_pressure: bool) -> Vec<QuickViewSectionId> {
        quick_view_visible_sections(
            &self.layout.order,
            &QuickViewVisibility {
                changes_visible: self.git_repo && (self.git_has_changes || self.has_pull_request),
                changes_held: self.changes_held,
                changes_was_shown: self.changes_was_shown,
                has_context_pressure,
                subagents_enabled: self.subagents_enabled,
                subagent_run_count: self.subagent_run_count,
            },
        )
    }

    /// Visible sections arranged by the active keyboard reorder draft, if any.
    pub fn shown_sections(&self, has_context_pressure: bool) -> Vec<QuickViewSectionId> {
        let visible = self.visible_sections(has_context_pressure);
        let Some(draft) = &self.draft else { return visible };
        if !visible.contains(&draft.id) {
            return visible;
        }
        let members: BTreeSet<QuickViewSectionId> = draft.order.iter().copied().collect();
        let mut queue = draft.order.iter().copied().filter(|id| visible.contains(id)).collect::<Vec<_>>().into_iter();
        visible
            .into_iter()
            .map(|entry| if members.contains(&entry) { queue.next().unwrap_or(entry) } else { entry })
            .collect()
    }

    /// Polls git status for `folder` (debounced by `GIT_POLL_INTERVAL_MS` unless `force` or
    /// the folder changed).
    pub fn refresh_git(&mut self, folder: Option<&Path>, git: &GitService, now_ms: i64, force: bool) {
        let Some(folder) = folder else {
            self.git_repo = false;
            self.git_branch = None;
            self.git_detached = false;
            self.git_has_changes = false;
            self.git_folder = None;
            return;
        };
        let folder_changed = self.git_folder.as_deref() != Some(folder);
        if !force && !folder_changed && now_ms.saturating_sub(self.last_git_poll_ms) < GIT_POLL_INTERVAL_MS {
            return;
        }
        self.git_folder = Some(folder.to_owned());
        self.last_git_poll_ms = now_ms;
        match git.workspace_summary(folder, None) {
            Ok(summary) => {
                self.git_repo = summary.info.is_repo;
                self.git_branch = summary.info.branch;
                self.git_detached = summary.info.detached;
                self.git_has_changes = summary.info.is_repo && (summary.info.uncommitted > 0 || summary.info.ahead > 0);
            }
            Err(_) => {
                self.git_repo = false;
                self.git_branch = None;
                self.git_detached = false;
                self.git_has_changes = false;
            }
        }
    }

    /// The collapsed Environment header: the current branch, or Local outside Git
    /// (`useEnvironmentSummary`).
    pub fn environment_summary(&self) -> String {
        if !self.git_repo {
            "Local".to_owned()
        } else if self.git_detached {
            "Detached HEAD".to_owned()
        } else {
            self.git_branch.clone().unwrap_or_else(|| "Local".to_owned())
        }
    }

    /// Notes which cards show now. A card that came or went drops a held draft quietly, and one
    /// that left mid-drag takes the drag with it. Answers the cards that left.
    fn note_visible(&mut self, visible: Vec<QuickViewSectionId>) -> Vec<QuickViewSectionId> {
        self.changes_was_shown = visible.contains(&QuickViewSectionId::Changes);
        if !self.changes_was_shown {
            self.git_menu_open = false;
        }
        self.draft.take_if(|draft| draft.original != visible);
        self.drag.take_if(|drag| !visible.contains(&drag.id));
        let previous = std::mem::replace(&mut self.last_visible, visible);
        previous.into_iter().filter(|id| !self.last_visible.contains(id)).collect()
    }
}

/// Why Git actions are unavailable right now (`gitMutationBlockedReason`).
pub fn git_mutation_blocked_reason(s: &App) -> Option<&'static str> {
    if s.environment_ui.git_busy {
        Some("Wait for the current Git operation to finish.")
    } else if s.composer_snap.is_generating {
        Some("Stop the current response before changing Git state.")
    } else if s.environment_ui.file_dirty {
        Some("Save or discard the open file's edits before changing Git state.")
    } else {
        None
    }
}

/// The open chat's pull request, if it has one (`useChatCurrentPullRequest`).
fn chat_pull_request(s: &App) -> Option<&aiden_github::chat_pull_requests::ChatPullRequestView> {
    s.open_chat_id()?;
    s.github_pr.current.as_ref()
}

/// The inputs of [`QuickViewState::visible_sections`] that live elsewhere in the app.
fn sync_inputs(s: &mut App) {
    s.quick_view.has_pull_request = chat_pull_request(s).is_some();
    s.quick_view.changes_held = s.git.commit_dialog.open || s.git.push_dialog.open || s.environment_ui.git_busy;
}

/// Active workspace folder and name for Quick View, when the current chat has a workspace folder.
pub fn active_workspace_info(s: &App) -> Option<(String, String, PathBuf)> {
    let ws = s.top_bar_workspace_entry().or_else(|| {
        s.composer_snap.active_workspace_id.as_deref().and_then(|id| s.workspaces.iter().find(|w| w.id == id))
    })?;
    if ws.no_workspace {
        return None;
    }
    let folder = ws.folder_path.as_deref().filter(|p| !p.is_empty())?;
    Some((ws.id.clone(), ws.name.clone(), PathBuf::from(folder)))
}

fn has_context_pressure(s: &App) -> bool {
    s.composer_snap.context.is_some()
}

fn git_service_for(s: &App) -> GitService {
    let platform = match s.env.platform {
        Platform::MacOs => ExecPlatform::Darwin,
        // `ExecPlatform::Linux` covers Linux and other POSIX hosts; Windows is unsupported for v1.0.
        Platform::Linux | Platform::Other => ExecPlatform::Linux,
    };
    let env = aiden_core::EnvSnapshot::from_pairs(s.env.child_env.iter().cloned());
    let clock = Arc::clone(&s.env.clock);
    GitService::workspace_summary_reader(GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env,
        platform,
        clock: Arc::clone(&clock),
        resolver: Arc::new(GitExecutableResolver::system(clock)),
    })
}

/// The folder Quick View may read: the workspace's, unless file access is off.
fn readable_folder(s: &App) -> Option<PathBuf> {
    let (id, _, folder) = active_workspace_info(s)?;
    (s.workspace_permission_for(&id) != "none").then_some(folder)
}

/// Polls Quick View's git status while open; a closed Quick View asks for nothing. Answers whether
/// what it draws changed, so a card that leaves is redrawn without another event.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    if !s.environment_ui.quick_view_open {
        return false;
    }
    let drawn = |q: &QuickViewState| (q.git_repo, q.git_branch.clone(), q.git_detached, q.last_visible.clone());
    let before = drawn(&s.quick_view);
    let folder = readable_folder(s);
    let now_ms = s.now();
    let git = git_service_for(s);
    s.quick_view.refresh_git(folder.as_deref(), &git, now_ms, false);
    sync_inputs(s);
    let visible = s.quick_view.visible_sections(has_context_pressure(s));
    let first = visible.first().copied();
    let left = s.quick_view.note_visible(visible);
    // A card that held focus and left hands it to the first remaining card.
    let focus_lost = tx.focused().is_none() || left.iter().any(|id| tx.focus_within(&id.section_key()));
    if let Some(first) = first
        && !left.is_empty()
        && focus_lost
        && s.environment_ui.quick_view_visible(s.environment_container_width())
    {
        tx.focus(first.header_key(), true);
    }
    before != drawn(&s.quick_view)
}

/// Called when Quick View opens or closes: persists the preference and drops any held card.
/// Opening reads Git at once and focuses the first card's header.
pub fn on_open_changed(s: &mut App, open: bool, tx: &mut Tx) {
    s.quick_view.draft = None;
    s.quick_view.drag = None;
    s.quick_view.git_menu_open = false;
    ui_state::persist(s, QUICK_VIEW_OPEN_STORAGE_KEY, if open { "true" } else { "false" });
    if open {
        let folder = readable_folder(s);
        let now_ms = s.now();
        let git = git_service_for(s);
        s.quick_view.refresh_git(folder.as_deref(), &git, now_ms, true);
        sync_inputs(s);
        let visible = s.quick_view.visible_sections(has_context_pressure(s));
        s.quick_view.note_visible(visible.clone());
        if let Some(&first) = visible.first() {
            tx.focus(first.header_key(), true);
        }
    }
}

fn commit_layout(s: &mut App, next: QuickViewLayout) {
    let serialized = next.serialize();
    s.quick_view.layout = next;
    ui_state::persist(s, QUICK_VIEW_LAYOUT_STORAGE_KEY, &serialized);
}

/// Puts a held card back where it was: focus left its grip, or a pointer pressed it.
fn cancel_held_section(s: &mut App, id: QuickViewSectionId) {
    let Some(current) = s.quick_view.draft.take_if(|draft| draft.id == id) else { return };
    s.quick_view.announcement =
        reorder_message(ReorderMessageKind::Cancel, id.title(), current.position(true), current.order.len());
}

fn handle_grip_key(s: &mut App, id: QuickViewSectionId, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.alt || ev.mods.ctrl || ev.mods.cmd || ev.mods.logo {
        return false;
    }
    let held = s.quick_view.draft.as_ref().filter(|d| d.id == id).cloned();
    let visible = s.quick_view.visible_sections(has_context_pressure(s));
    let total = visible.len();
    match (&held, &ev.key) {
        (None, Key::Text(c)) if c == " " => {
            if let Some(next) = ReorderDraft::pick_up(&visible, id) {
                s.quick_view.announcement =
                    reorder_message(ReorderMessageKind::Pick, id.title(), next.position(false), total);
                s.quick_view.draft = Some(next);
                tx.focus(id.grip_key(), true);
                return true;
            }
            false
        }
        (None, Key::Enter) => {
            if let Some(next) = ReorderDraft::pick_up(&visible, id) {
                s.quick_view.announcement =
                    reorder_message(ReorderMessageKind::Pick, id.title(), next.position(false), total);
                s.quick_view.draft = Some(next);
                tx.focus(id.grip_key(), true);
                return true;
            }
            false
        }
        (Some(current), Key::Text(c)) if c == " " => {
            let pos = current.position(false);
            let changed = current.changed();
            let to_idx = current.order.iter().position(|&entry| entry == id).unwrap_or(0);
            s.quick_view.draft = None;
            s.quick_view.announcement = reorder_message(ReorderMessageKind::Drop, id.title(), pos, total);
            if changed {
                let next = s.quick_view.layout.move_section(id, to_idx, &visible);
                commit_layout(s, next);
            }
            tx.focus(id.grip_key(), true);
            true
        }
        (Some(current), Key::Enter) => {
            let pos = current.position(false);
            let changed = current.changed();
            let to_idx = current.order.iter().position(|&entry| entry == id).unwrap_or(0);
            s.quick_view.draft = None;
            s.quick_view.announcement = reorder_message(ReorderMessageKind::Drop, id.title(), pos, total);
            if changed {
                let next = s.quick_view.layout.move_section(id, to_idx, &visible);
                commit_layout(s, next);
            }
            tx.focus(id.grip_key(), true);
            true
        }
        (Some(current), Key::Escape) => {
            let orig_pos = current.position(true);
            s.quick_view.draft = None;
            s.quick_view.announcement = reorder_message(ReorderMessageKind::Cancel, id.title(), orig_pos, total);
            tx.focus(id.grip_key(), true);
            true
        }
        (Some(current), Key::Up) => {
            let next = current.step(ReorderStep::Previous);
            if next != *current {
                s.quick_view.announcement =
                    reorder_message(ReorderMessageKind::Move, id.title(), next.position(false), total);
                s.quick_view.draft = Some(next);
            }
            tx.focus(id.grip_key(), true);
            true
        }
        (Some(current), Key::Down) => {
            let next = current.step(ReorderStep::Next);
            if next != *current {
                s.quick_view.announcement =
                    reorder_message(ReorderMessageKind::Move, id.title(), next.position(false), total);
                s.quick_view.draft = Some(next);
            }
            tx.focus(id.grip_key(), true);
            true
        }
        (Some(current), Key::Home) => {
            let next = current.step(ReorderStep::First);
            if next != *current {
                s.quick_view.announcement =
                    reorder_message(ReorderMessageKind::Move, id.title(), next.position(false), total);
                s.quick_view.draft = Some(next);
            }
            tx.focus(id.grip_key(), true);
            true
        }
        (Some(current), Key::End) => {
            let next = current.step(ReorderStep::Last);
            if next != *current {
                s.quick_view.announcement =
                    reorder_message(ReorderMessageKind::Move, id.title(), next.position(false), total);
                s.quick_view.draft = Some(next);
            }
            tx.focus(id.grip_key(), true);
            true
        }
        _ => false,
    }
}

/// Whether the Environment card's branch row (the branch menu's trigger) is on screen.
pub fn branch_row_shown(s: &App) -> bool {
    let cw = s.environment_container_width();
    s.environment_ui.quick_view_visible(cw)
        && s.environment_ui.git_probe.is_repo
        && active_workspace_info(s).is_some()
        && s.quick_view.layout.is_expanded(QuickViewSectionId::Environment)
        && s.quick_view.shown_sections(has_context_pressure(s)).contains(&QuickViewSectionId::Environment)
}

/// Shown in place of the cards when the workspace has no readable folder (`QuickViewUnavailable`).
fn unavailable(title: &str, description: &str, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    col()
        .key("quick-view-unavailable")
        .w_full()
        .min_h(192.0)
        .justify_center()
        .radius(RADII.dialog)
        .fill(p.popover)
        .border(1.0, p.separator.alpha(p.separator.a * 0.5))
        .child(aiden_ui::components::text::empty_state(title, Some(description.to_owned()), None, true, p, t))
}

/// Quick View's live status line and its cards (`environment-panel.tsx` `QuickViewCards`),
/// drawn inside the Quick View surface that [`crate::environment_ui`] places.
pub fn cards(s: &App, cx: &Cx<App>) -> El {
    let (p, t, m) = kit(s);
    let (ws_name, ws_folder) = match active_workspace_info(s) {
        Some((id, name, folder)) if s.workspace_permission_for(&id) != "none" => (name, folder),
        Some(_) => {
            return unavailable(
                "File access is off",
                "Change this workspace from No Access to inspect its local environment.",
                &p,
                &t,
            );
        }
        None => {
            return unavailable(
                "No workspace folder",
                "Choose a local workspace to see its environment, changes, and branch.",
                &p,
                &t,
            );
        }
    };
    let context_visible = has_context_pressure(s);
    let visible = s.quick_view.visible_sections(context_visible);
    let shown = s.quick_view.shown_sections(context_visible);
    let rects: Vec<(f32, f32)> =
        visible.iter().map(|id| cx.window_layout(&id.section_key()).map_or((0.0, 44.0), |r| (r[1], r[3]))).collect();

    let mut cards = col().key("quick-view-cards").w_full().gap(8.0);
    for id in shown {
        let collapsed = !s.quick_view.layout.is_expanded(id);
        let held = s.quick_view.draft.as_ref().is_some_and(|d| d.id == id);
        let drag = s.quick_view.drag.as_ref().filter(|drag| drag.active);
        let dragging = drag.is_some_and(|drag| drag.id == id);
        let visible_index = visible.iter().position(|&v| v == id).unwrap_or(0);

        let (summary_text, summary_a11y) = match id {
            QuickViewSectionId::Environment => {
                let summary = s.quick_view.environment_summary();
                (Some(summary.clone()), Some(summary))
            }
            QuickViewSectionId::Changes => {
                let probe = &s.environment_ui.git_probe;
                if probe.is_repo {
                    let visual = if probe.changed_files == 0 {
                        "Clean".to_owned()
                    } else {
                        format!("+{} \u{2212}{}", probe.additions, probe.deletions)
                    };
                    let spoken = changes_summary_label(probe.changed_files, probe.additions, probe.deletions);
                    (Some(visual), Some(spoken))
                } else {
                    (None, None)
                }
            }
            // `ContextSummaryMeter`: the composer meter's percent of usable input.
            QuickViewSectionId::Context => s
                .composer_snap
                .context
                .as_ref()
                .map(|ctx| {
                    let percent = context_pressure_percent(ctx.percent_of_usable_input);
                    (Some(context_percent_label(percent, ctx.context_tokens)), Some(format!("{percent} percent used")))
                })
                .unwrap_or((None, None)),
            QuickViewSectionId::Subagents => {
                let summary =
                    aiden_transcript_core::subagent_view::subagent_overview_summary(&s.open_chat_subagent_views());
                (Some(summary.secondary), Some(summary.aria_label))
            }
        };

        let mut header_btn = row()
            .key(id.header_key())
            .role("button")
            .label(id.title())
            .expanded(!collapsed)
            .focusable(true)
            .grow(1.0)
            .min_w(0.0)
            .min_h(36.0)
            .items_center()
            .gap(4.0)
            .px(10.0)
            .radius(RADII.control)
            .fill(CLEAR)
            .hover_fill(p.list_hover)
            .focus_fill(p.list_hover)
            .focus_default(&p)
            .press_on_return()
            .on_press(move |s: &mut App, _tx: &mut Tx| {
                let mut next = s.quick_view.layout.clone();
                next.toggle_expanded(id);
                commit_layout(s, next);
            })
            .child(text(id.title()).font(t.strong).color(p.text).truncate().min_w(0.0))
            .child(
                icon(if collapsed { &lucide::CHEVRON_RIGHT } else { &lucide::CHEVRON_DOWN }, 14.0)
                    .color(p.text3)
                    .a11y_hidden(),
            );

        if let Some(summary) = &summary_text
            && collapsed
        {
            let spoken = summary_a11y.clone().unwrap_or_else(|| summary.clone());
            header_btn = header_btn
                .description(spoken)
                .child(el().grow(1.0))
                .child(text(summary.clone()).font(t.small).color(p.text3).truncate().a11y_hidden());
        }

        let mut header_row = row()
            .key(format!("quick-view-header-row-{}", id.id_str()))
            .w_full()
            .items_center()
            .gap(2.0)
            .px(4.0)
            .pt(4.0)
            .pb(if collapsed { 4.0 } else { 0.0 })
            .child(header_btn);

        if id == QuickViewSectionId::Environment {
            let file_manager = if s.env.platform == Platform::MacOs { "Finder" } else { "Files" };
            let open_label = format!("Show {ws_name} in {file_manager}");
            let folder_to_open = ws_folder.clone();
            header_row = header_row.child(
                Button::<App>::new(QUICK_VIEW_OPEN_FOLDER_KEY, open_label.clone())
                    .icon(&lucide::ARROW_UP_RIGHT)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(move |s: &mut App, _| {
                        if let Err(err) = s.env.opener.open(OpenRequest::Reveal(folder_to_open.clone())) {
                            let message = err.to_string();
                            let title =
                                if message.is_empty() { "Couldn't open this folder." } else { message.as_str() };
                            s.toast_error_now(title, None);
                        }
                    })
                    .build(&p, &t)
                    .help(open_label),
            );
        }

        if id == QuickViewSectionId::Changes {
            use crate::environment_ui::{QV_CHANGES_SIDEBAR_KEY, ReviewSubtab};
            header_row = header_row.child(
                Button::<App>::new(QV_CHANGES_SIDEBAR_KEY, "Open Changes in sidebar")
                    .icon(&lucide::PANEL_RIGHT)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(s.environment_ui.git_busy)
                    .reduced(m.reduced)
                    .on_press(|s: &mut App, tx| {
                        s.show_environment_tools(
                            aiden_shell::host::TopBarToolTab::Review,
                            Some(ReviewSubtab::Changes),
                            Some(QV_CHANGES_SIDEBAR_KEY.to_owned()),
                            tx,
                        );
                    })
                    .build(&p, &t)
                    .help("Open Changes in sidebar"),
            );
        }

        if id == QuickViewSectionId::Context {
            header_row = header_row.child(
                Button::<App>::new(QUICK_VIEW_CONTEXT_OPEN_KEY, "Open Context in sidebar")
                    .icon(&lucide::PANEL_RIGHT)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(s.environment_ui.git_busy)
                    .reduced(m.reduced)
                    .on_press(|s: &mut App, tx| {
                        s.show_environment_tools(
                            aiden_shell::host::TopBarToolTab::Context,
                            None,
                            Some(QUICK_VIEW_CONTEXT_OPEN_KEY.to_owned()),
                            tx,
                        );
                    })
                    .build(&p, &t)
                    .help("Open Context in sidebar"),
            );
        }

        if id == QuickViewSectionId::Subagents {
            header_row = header_row.child(
                Button::<App>::new(QUICK_VIEW_SUBAGENTS_OPEN_KEY, "Open Subagents in sidebar")
                    .icon(&lucide::PANEL_RIGHT)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(s.environment_ui.git_busy)
                    .reduced(m.reduced)
                    .on_press(|s: &mut App, tx| {
                        s.show_environment_tools(
                            aiden_shell::host::TopBarToolTab::Subagents,
                            None,
                            Some(QUICK_VIEW_SUBAGENTS_OPEN_KEY.to_owned()),
                            tx,
                        );
                    })
                    .build(&p, &t)
                    .help("Open Subagents in sidebar"),
            );
        }

        let drag_rects = rects.clone();
        let drag_visible = visible.clone();
        let mut grip = el()
            .key(id.grip_key())
            .role("button")
            .label(format!("Move {}", id.title()))
            .focusable(true)
            .w(20.0)
            .h(28.0)
            .items_center()
            .justify_center()
            .radius(RADII.control)
            .fill(if held { p.list_selection } else { CLEAR })
            .hover_fill(p.list_hover)
            .focus_fill(p.list_hover)
            .focus_default(&p)
            .group_opacity(if held || dragging { 1.0 } else { 0.0 }, 1.0)
            .help("Drag, or press Space and the arrow keys, to reorder")
            .child(icon(&lucide::GRIP_VERTICAL, 14.0).color(p.text3).a11y_hidden())
            .on_key(move |s: &mut App, ev, tx| handle_grip_key(s, id, ev, tx))
            .on_focus_change(move |s: &mut App, focused, tx| {
                // A move can blur the grip for a moment; only a real departure cancels.
                if !focused && tx.focused() != Some(id.grip_key().as_str()) {
                    cancel_held_section(s, id);
                }
            })
            .drag_threshold(4.0)
            .on_drag(move |s: &mut App, drag: &mut Drag, tx: &mut Tx| match drag.phase {
                Phase::Down => {
                    cancel_held_section(s, id);
                    s.quick_view.drag = Some(PointerDrag {
                        id,
                        from: visible_index,
                        rects: drag_rects.clone(),
                        target: visible_index,
                        active: false,
                        dy: 0.0,
                    });
                }
                Phase::Move => {
                    if let Some(active) = &mut s.quick_view.drag
                        && active.id == id
                        // `DRAG_THRESHOLD_PX`: a press that has barely moved is not a drag yet.
                        && (active.active || drag.dy.abs() >= 4.0)
                    {
                        (active.dy, active.target) = active.travel(drag.dy);
                        active.active = true;
                    }
                }
                Phase::Up => {
                    let cancelled = drag.cancelled();
                    if let Some(active) = s.quick_view.drag.take()
                        && active.id == id
                        && !cancelled
                    {
                        let (_, target) = active.travel(drag.dy);
                        if active.active && target != active.from {
                            let next = s.quick_view.layout.move_section(id, target, &drag_visible);
                            commit_layout(s, next);
                            let pos = target.min(drag_visible.len().saturating_sub(1)) + 1;
                            s.quick_view.announcement =
                                reorder_message(ReorderMessageKind::Drop, id.title(), pos, drag_visible.len());
                            tx.focus(id.grip_key(), false);
                        }
                    }
                }
            });
        if !m.reduced {
            grip = grip.press_offset(0.0, MOTION.press_distance);
        }
        header_row = header_row.child(grip);

        let mut card = col()
            .key(id.section_key())
            .role("region")
            .label(id.title())
            .hover_group_pointer()
            .w_full()
            .radius(RADII.dialog)
            .fill(p.popover)
            .border(1.0, p.separator.alpha(p.separator.a * 0.5))
            .child(header_row);
        if let Some(drag) = drag {
            card = card.offset(0.0, drag.shift(visible_index));
            if dragging {
                // The card follows the pointer at once; its siblings slide aside on the spring.
                card = card.offset_motion(rune::Anim::INSTANT).paint_order(10);
                if !m.reduced {
                    card = card.scale(1.02);
                }
            }
        }

        if !collapsed && let Some(body) = card_body(s, id, &ws_name) {
            card = card.child(body);
        }

        cards = cards.child(card);
    }

    let status = text(s.quick_view.announcement.clone())
        .key(QUICK_VIEW_STATUS_KEY)
        .role("status")
        .font(t.mini)
        .color(p.text3)
        .h(0.0);

    col().key("quick-view-cards-list").w_full().gap(8.0).child(status).child(cards)
}

/// A card row's icon, label and trailing detail.
fn fill_row(row: El, glyph: &'static rune::Icon, label: String, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    row.child(row_icon(glyph, p)).child(text(label).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0))
}

/// `ChangesMeta`: the line totals, or a green "Clean".
fn changes_meta(probe: &crate::environment_ui::WorkspaceGitProbe, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let green = p.status(aiden_ui::pal::Tone::Green).ink;
    if probe.changed_files == 0 {
        return row()
            .items_center()
            .gap(6.0)
            .child(icon(&lucide::CHECK, 14.0).color(green).a11y_hidden())
            .child(text("Clean").font(t.small).color(green));
    }
    let red = p.status(aiden_ui::pal::Tone::Red).ink;
    row()
        .items_center()
        .gap(8.0)
        .child(text(format!("+{}", probe.additions)).font(t.code).color(green))
        .child(text(format!("\u{2212}{}", probe.deletions)).font(t.code).color(red))
}

/// The open Changes card (`ChangesRows`): the working tree, Commit or push, Compare branch and
/// the chat's pull request, then why an action is unavailable.
fn changes_rows(s: &App, body: El) -> Option<El> {
    use crate::environment_ui::{QV_ROW_CHANGES_KEY, QV_ROW_COMPARE_KEY, ReviewSubtab};
    use aiden_shell::host::TopBarToolTab;
    let probe = &s.environment_ui.git_probe;
    if !probe.is_repo {
        return None;
    }
    let (p, t, m) = kit(s);
    let blocked = git_mutation_blocked_reason(s);
    let tools_disabled = s.environment_ui.git_busy;
    let open_review = |key: &'static str, mode: ReviewSubtab| {
        move |s: &mut App, tx: &mut Tx| {
            if !s.environment_ui.git_busy {
                s.show_environment_tools(TopBarToolTab::Review, Some(mode), Some(key.to_owned()), tx);
            }
        }
    };
    let summary = changes_summary_label(probe.changed_files, probe.additions, probe.deletions);
    let changes = overview_row(QV_ROW_CHANGES_KEY, format!("Changes, {summary}"), tools_disabled, &p)
        .on_press(open_review(QV_ROW_CHANGES_KEY, ReviewSubtab::Changes));
    let mut body = body.gap(0.0).child(
        fill_row(changes, &lucide::GIT_COMPARE_ARROWS, "Changes".to_owned(), &p, &t).child(changes_meta(probe, &p, &t)),
    );

    let files = match probe.changed_files {
        0 => None,
        1 => Some("1 file".to_owned()),
        count => Some(format!("{count} files")),
    };
    let mut label = "Commit or push".to_owned();
    if probe.changed_files > 0 {
        let noun = if probe.changed_files == 1 { "file" } else { "files" };
        label.push_str(&format!(", {} changed {noun}", probe.changed_files));
    }
    if probe.ahead > 0 {
        label.push_str(&format!(", {} commits ahead of the last-fetched upstream", probe.ahead));
    }
    let ahead = (probe.ahead > 0).then(|| format!("\u{2191}{}", probe.ahead));
    let trailing = match (files, ahead) {
        (None, None) => icon(&lucide::CHEVRON_RIGHT, 14.0).color(p.text3).a11y_hidden(),
        (files, ahead) => {
            let detail = [files, ahead].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
            text(detail).font(t.small).color(p.text3).truncate().max_w(208.0)
        }
    };
    let menu_open = s.quick_view.git_menu_open && blocked.is_none();
    let commit = overview_row(QUICK_VIEW_GIT_ACTION_KEY, label, blocked.is_some(), &p)
        .help(blocked.unwrap_or("Commit local changes or push the current branch"))
        .has_popup(rune::HasPopup::Menu)
        .expanded(menu_open)
        .on_press(|s: &mut App, _: &mut Tx| {
            if git_mutation_blocked_reason(s).is_some() {
                return;
            }
            // Both dialogs open on the state read here, as the menu's own descriptions do.
            s.git_review_refresh();
            s.quick_view.git_menu_highlight = None;
            s.quick_view.git_menu_open = true;
        });
    body = body
        .child(fill_row(commit, &lucide::GIT_COMMIT_HORIZONTAL, "Commit or push".to_owned(), &p, &t).child(trailing));
    if menu_open {
        body = body.child(git_menu(s, &m, &p, &t));
    }

    let compare = overview_row(
        QV_ROW_COMPARE_KEY,
        "Compare branch using local and last-fetched references".to_owned(),
        tools_disabled,
        &p,
    )
    .on_press(open_review(QV_ROW_COMPARE_KEY, ReviewSubtab::Compare));
    body = body.child(
        fill_row(compare, &lucide::GIT_COMPARE_ARROWS, "Compare branch".to_owned(), &p, &t)
            .child(icon(&lucide::ARROW_UP_RIGHT, 14.0).color(p.text3).a11y_hidden()),
    );

    if let Some(view) = chat_pull_request(s) {
        let state = crate::github_pr::state_label(view);
        let name = view.title.as_deref().filter(|title| !title.is_empty()).or(view.head_branch.as_deref());
        let url = view.url.clone();
        let label = format!("Pull request #{}, {state}. Opens on GitHub", view.number);
        body = body.child(
            overview_row(QUICK_VIEW_PULL_REQUEST_KEY, label, false, &p)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    let options = aiden_browser::link_opener::OpenLinkOptions::default();
                    aiden_feature_transcript::link_open::open_link(s, &url, options, tx);
                })
                .child(
                    el().w(18.0).h(18.0).items_center().justify_center().child(crate::github_pr::state_icon(view, &p)),
                )
                .child(
                    text(format!("#{} {}", view.number, name.unwrap_or_default()))
                        .font(t.regular)
                        .color(p.text)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0),
                )
                .child(text(state).font(t.small).color(p.text3)),
        );
    }

    let warning = p.status(aiden_ui::pal::Tone::Warning).ink;
    let review = s.git.review.as_ref().filter(|review| review.is_repo);
    let note = if let Some(reason) = blocked {
        Some((reason.to_owned(), p.text3))
    } else if let Some(review) =
        review.filter(|review| review.summary.file_count > 0 && !review.commit.allowed && probe.changed_files > 0)
    {
        let reason = review.commit.reason.clone();
        Some((reason.unwrap_or_else(|| "Refresh Review before committing these changes.".to_owned()), warning))
    } else {
        s.git.push_error.as_ref().map(|error| (format!("Push state unavailable: {error}"), warning))
    };
    if let Some((note, ink)) = note {
        body = body.child(
            text(note).key(QUICK_VIEW_CHANGES_NOTE_KEY).role("status").font(t.small).color(ink).wrap().mt(8.0).px(10.0),
        );
    }
    Some(body)
}

/// Commit changes and Push branch, each with what it would do or why it can't.
fn git_menu(s: &App, m: &aiden_ui::Motion, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
    let review = s.git.review.as_ref();
    let commit = match review {
        Some(review) if review.commit.allowed => {
            let count = review.summary.file_count;
            format!("{count} reviewed {}", if count == 1 { "file" } else { "files" })
        }
        Some(review) => review.commit.reason.clone().unwrap_or_else(|| "Loading Review\u{2026}".to_owned()),
        None if s.git_reviewing() => "Loading Review\u{2026}".to_owned(),
        None => "Review unavailable \u{b7} open Changes to retry".to_owned(),
    };
    let push = match s.git.capability.as_ref() {
        Some(push) if push.allowed => format!(
            "{}/{}",
            push.suggested_remote.as_deref().unwrap_or("remote"),
            push.destination_branch.as_deref().or(push.branch.as_deref()).unwrap_or_default()
        ),
        Some(push) => push.reason.clone().unwrap_or_else(|| "Push unavailable".to_owned()),
        None if s.git_reading_push_state() => "Loading push state\u{2026}".to_owned(),
        None => "Push state unavailable \u{b7} select to retry".to_owned(),
    };
    let entries = [
        MenuEntry::item(
            MenuItem::new("commit", "Commit changes")
                .icon(&lucide::GIT_COMMIT_HORIZONTAL)
                .sublabel(commit)
                .disabled(review.is_none()),
        ),
        MenuEntry::item(MenuItem::new("push", "Push branch").icon(&lucide::CLOUD_UPLOAD).sublabel(push)),
    ];
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(|s: &mut App, id: &str, tx: &mut Tx| {
            s.quick_view.git_menu_open = false;
            match id {
                "commit" => s.git_show_commit_dialog(QUICK_VIEW_GIT_ACTION_KEY, tx),
                _ if s.git.capability.is_some() => s.git_show_push_dialog(QUICK_VIEW_GIT_ACTION_KEY, tx),
                _ => {
                    s.git_refresh_capability();
                    tx.focus(QUICK_VIEW_GIT_ACTION_KEY, false);
                }
            }
        }),
        highlight: std::rc::Rc::new(|s: &mut App, row| s.quick_view.git_menu_highlight = row),
        dismiss: Box::new(|s: &mut App, _| s.quick_view.git_menu_open = false),
    };
    menu(
        QUICK_VIEW_GIT_MENU_KEY,
        QUICK_VIEW_GIT_ACTION_KEY,
        &entries,
        s.quick_view.git_menu_highlight,
        handlers,
        m,
        p,
        t,
    )
    .w(288.0)
}

/// `ROW`'s grid (`grid min-h-9 grid-cols-[18px_minmax(0,1fr)_auto] items-center gap-2.5
/// px-2.5`) for a static Environment row.
fn overview_grid() -> El {
    row().w_full().min_h(36.0).items_center().gap(10.0).px(10.0).radius(RADII.control)
}

/// `ROW` as a button: list hover, list selection while pressed or keyboard-focused, and 45%
/// opacity with no pointer events while disabled.
fn overview_row(key: &'static str, label: String, disabled: bool, p: &aiden_ui::Pal) -> El {
    let mut r = overview_grid()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!disabled)
        .no_focus_ring()
        .focus_fill(p.list_selection)
        .press_on_return();
    if disabled {
        r = r.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    } else {
        r = r.hover_fill(p.list_hover).press_fill(p.list_selection);
    }
    r
}

/// The row's 18 pt icon cell (`size-4.5 text-secondary`).
fn row_icon(glyph: &'static rune::Icon, p: &aiden_ui::Pal) -> El {
    el().w(18.0).h(18.0).child(icon(glyph, 18.0).color(p.text2).a11y_hidden())
}

/// `parentFolderLabel`: the folder's parent with a macOS or Linux home folder shortened to `~`,
/// middle-truncated to 32 characters.
fn parent_folder_label(folder_path: &str) -> String {
    let trimmed = folder_path.trim_end_matches(['/', '\\']);
    let cut = trimmed.rfind(['/', '\\']);
    let parent = match cut {
        Some(0) => "/".to_owned(),
        Some(i) => trimmed[..i].to_owned(),
        None => trimmed.to_owned(),
    };
    let home = {
        let mut out = parent.clone();
        for root in ["/Users/", "/home/"] {
            if let Some(rest) = parent.strip_prefix(root) {
                let (_user, tail) = rest.split_once('/').map_or((rest, ""), |(u, t)| (u, t));
                out = if tail.is_empty() && !rest.contains('/') { "~".to_owned() } else { format!("~/{tail}") };
                break;
            }
        }
        out
    };
    aiden_shell::sidebar::truncate_path_middle(&home, 32)
}

/// The open body of a card (`environment-panel.tsx` `quickViewSectionContent`).
fn card_body(s: &App, id: QuickViewSectionId, ws_name: &str) -> Option<El> {
    use crate::environment_ui::{BRANCH_SEARCH_KEY, QV_ROW_BRANCH_KEY, QV_ROW_FILES_KEY};
    use aiden_shell::host::TopBarToolTab;
    let body = col().w_full().px(4.0).pb(4.0).gap(2.0);
    match id {
        QuickViewSectionId::Environment => {
            // `EnvironmentRows` (`environment-overview.tsx`): Folder, Local, then the branch
            // picker's `overview` trigger (or a static Branch row outside Git).
            let (p, t, _) = kit(s);
            let ws = s.top_bar_workspace_entry();
            let folder = ws.and_then(|w| w.folder_path.clone()).filter(|f| !f.is_empty());
            let permission = ws.map(|w| s.workspace_permission_for(&w.id)).unwrap_or_default();
            let mut body = body.gap(0.0);
            if let Some(folder) = &folder {
                let disabled = permission == "none";
                let browse_disabled = disabled || s.environment_ui.git_busy;
                // `{name}<span className="text-tertiary"> · {parent}</span>`.
                let full = format!("{ws_name} \u{b7} {}", parent_folder_label(folder));
                let parent_span = rune::Span::new(ws_name.len(), full.len()).color(p.text3);
                let label =
                    text(full).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0).spans(vec![parent_span]);
                let mut browse = row()
                    .min_h(36.0)
                    .min_w(0.0)
                    .grow(1.0)
                    .shrink()
                    .items_center()
                    .gap(10.0)
                    .px(10.0)
                    .radius(RADII.control)
                    .key(QV_ROW_FILES_KEY)
                    .role("button")
                    .label(format!("Browse files in {ws_name}"))
                    .focusable(!browse_disabled)
                    .no_focus_ring()
                    .focus_fill(p.list_selection)
                    .press_on_return()
                    .help(folder.clone())
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        if s.environment_ui.git_busy {
                            return;
                        }
                        s.show_environment_tools(TopBarToolTab::Files, None, Some(QV_ROW_FILES_KEY.to_owned()), tx);
                    })
                    .child(row_icon(&lucide::FOLDER, &p))
                    .child(label);
                if browse_disabled {
                    browse = browse.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
                } else {
                    browse = browse.hover_fill(p.list_hover).press_fill(p.list_selection);
                }
                let preferred_editor = crate::core::external_editors::resolve_preferred_editor_id(
                    &s.external_editors.editors,
                    s.external_editors.preferred_id.as_deref(),
                )
                .and_then(|id| s.external_editors.editors.iter().find(|e| e.id == id).cloned());
                let mut folder_row = row().w_full().items_center().gap(4.0).child(browse);
                if let (Some(editor), Some(ws_id)) = (preferred_editor, ws.map(|w| w.id.clone())) {
                    let open_label = format!("Open in {}", editor.label);
                    let editor_id = editor.id.clone();
                    let editor_label = editor.label.clone();
                    let m = aiden_ui::Motion::new(s.applied.reduce_motion);
                    let open_btn = Button::new(QV_ROW_OPEN_EDITOR_KEY, open_label.clone())
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::SQUARE_ARROW_OUT_UP_RIGHT)
                        .icon_only()
                        // `className="shrink-0 [&_svg]:size-3.5"`.
                        .icon_size(14.0)
                        .disabled(disabled)
                        .reduced(m.reduced)
                        .aria_label(open_label.clone())
                        .on_press(move |s: &mut App, _| {
                            if let Err(err) = s.open_workspace_in_editor(&editor_id, &ws_id) {
                                s.toast_error_now(
                                    &format!("Couldn't open this workspace in {editor_label}."),
                                    Some(&err),
                                );
                            }
                        })
                        .build(&p, &t)
                        .help(open_label);
                    folder_row = folder_row.child(open_btn);
                }
                body = body.child(folder_row);
            }
            let managed = ws.is_some_and(|w| w.managed_worktree);
            let local_detail = if managed { "Isolated worktree" } else { "Runs on this device" };
            let access_label = if permission == "full" { "Full access" } else { "Ask first" };
            body = body.child(
                overview_grid()
                    .key("qv-row-local")
                    .help(format!("{ws_name} \u{b7} {local_detail} \u{b7} {access_label}"))
                    .child(row_icon(&lucide::MONITOR, &p))
                    .child(text("Local").font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0))
                    .child(text(local_detail).font(t.small).color(p.text3).truncate().max_w(208.0)),
            );
            let probe = &s.environment_ui.git_probe;
            let blocked = git_mutation_blocked_reason(s);
            let branch_label = if probe.detached { Some("Detached HEAD".to_owned()) } else { probe.branch.clone() };
            if !(probe.is_repo && branch_label.is_some()) {
                body = body.child(
                    overview_grid()
                        .key("qv-row-branch-static")
                        .child(row_icon(&lucide::GIT_BRANCH, &p))
                        .child(text("Branch").font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0))
                        .child(text("Not a Git repository").font(t.small).color(p.text3).truncate().max_w(208.0)),
                );
            }
            if probe.is_repo
                && let Some(branch) = branch_label
            {
                // `currentSummary`: unborn + uncommitted / ahead / behind / upstream (`git-branch-picker.tsx`).
                let summary = probe.current_summary();
                let aria = match &summary {
                    Some(summary) => format!("Branch {branch}, {summary}"),
                    None => format!("Branch {branch}"),
                };
                let mut trailing = row().items_center().gap(6.0).min_w(0.0);
                if let Some(summary) = &summary {
                    trailing =
                        trailing.child(text(summary.clone()).font(t.small).color(p.text3).truncate().max_w(208.0));
                }
                trailing = trailing.child(rune::icon(&lucide::CHEVRON_DOWN, 16.0).color(p.text3).a11y_hidden());
                let trigger = overview_row(QV_ROW_BRANCH_KEY, aria, blocked.is_some(), &p)
                    .help(match (blocked, &summary) {
                        (Some(reason), _) => reason.to_owned(),
                        (None, Some(summary)) => format!("{branch} \u{b7} {summary}"),
                        (None, None) => branch.clone(),
                    })
                    .expanded(
                        s.environment_ui.branch_picker_open
                            && !s.environment_ui.branch_picker_programmatic
                            && !s.environment_ui.branch_picker_from_composer,
                    )
                    .has_popup(rune::HasPopup::Menu)
                    .child(row_icon(&lucide::GIT_BRANCH, &p))
                    .child(text(branch).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0))
                    .child(trailing);
                body = body.child(trigger.on_press(|s: &mut App, tx: &mut Tx| {
                    if git_mutation_blocked_reason(s).is_some() {
                        return;
                    }
                    s.refresh_workspace_git_probe();
                    s.refresh_branch_worktrees();
                    s.environment_ui.branch_picker_open = true;
                    s.environment_ui.create_branch_open = false;
                    s.environment_ui.create_worktree_open = false;
                    s.environment_ui.branch_picker_programmatic = false;
                    s.environment_ui.branch_picker_from_composer = false;
                    s.environment_ui.create_name_focused = false;
                    s.environment_ui.branch_search = rune::TextEdit::new("");
                    tx.focus(BRANCH_SEARCH_KEY, false);
                }));
            }
            Some(body)
        }
        QuickViewSectionId::Changes => changes_rows(s, body),
        // `ContextBreakdown`'s headline: the composer meter's details (the full category breakdown
        // ports with `context-breakdown.test.tsx`).
        QuickViewSectionId::Context => {
            let ctx = s.composer_snap.context.as_ref()?;
            let (p, t, _) = kit(s);
            let phase = context_meter_phase(ctx, s.composer_snap.compacting, s.composer_snap.recently_compacted);
            let emphasized = matches!(phase, ContextMeterPhase::CompactionPending | ContextMeterPhase::Compacting);
            let percent = context_pressure_percent(ctx.percent_of_usable_input);
            Some(body.child(aiden_feature_composer::context_meter_details(
                ctx,
                percent,
                emphasized,
                context_state_text(ctx, phase),
                &p,
                &t,
            )))
        }
        // `SubagentStatusGroups`: the run list ticks elapsed time, so it only exists while open.
        QuickViewSectionId::Subagents => {
            let views = s.open_chat_subagent_views();
            let theme = aiden_feature_transcript::TranscriptHost::markdown_theme(s);
            let props = aiden_feature_transcript::subagent_status_groups::SubagentStatusGroupsProps {
                runs: &views,
                stop_pending_run_ids: &s.subagents_ui.stop_pending,
                stop_errors: &s.subagents_ui.stop_errors,
                now_ms: s.now() as f64,
                completed_open: s.subagents_ui.status_groups_completed_open,
            };
            Some(body.child(aiden_feature_transcript::subagent_status_groups::view::<App>(&props, &theme)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_round_trips_and_preserves_hidden_followers() {
        let mut layout = QuickViewLayout::default();
        layout.toggle_expanded(QuickViewSectionId::Environment);
        let moved = layout.move_section(
            QuickViewSectionId::Changes,
            0,
            &[QuickViewSectionId::Environment, QuickViewSectionId::Changes],
        );
        assert_eq!(
            moved.order,
            vec![
                QuickViewSectionId::Changes,
                QuickViewSectionId::Context,
                QuickViewSectionId::Subagents,
                QuickViewSectionId::Environment,
            ]
        );
        let raw = moved.serialize();
        let parsed = QuickViewLayout::parse(Some(&raw));
        assert_eq!(parsed, moved);
    }

    #[test]
    fn drag_target_index_moves_past_neighbor_midpoint() {
        let rects = vec![(0.0, 44.0), (52.0, 44.0)];
        assert_eq!(drag_target_index(&rects, 1, -10.0), 1);
        assert_eq!(drag_target_index(&rects, 1, -40.0), 0);
        assert_eq!(drag_target_index(&rects, 0, 40.0), 1);
    }
}
