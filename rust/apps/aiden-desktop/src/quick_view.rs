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

/// Spoken summary of the working tree (`changesSummaryLabel` in `environment-overview.tsx`).
pub fn changes_summary_label(file_count: usize, additions: usize, deletions: usize) -> String {
    if file_count == 0 {
        return "working tree is clean".to_owned();
    }
    let noun = if file_count == 1 { "file" } else { "files" };
    format!("{file_count} {noun}, {additions} known additions, {deletions} known deletions")
}

const GIT_POLL_INTERVAL_MS: i64 = 1_000;

/// Quick View card identifiers (`QuickViewSectionId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QuickViewSectionId {
    Environment,
    Changes,
    Context,
    Subagents,
}

impl QuickViewSectionId {
    pub const ALL: [Self; 4] = [Self::Environment, Self::Changes, Self::Context, Self::Subagents];

    pub const fn id_str(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::Changes => "changes",
            Self::Context => "context",
            Self::Subagents => "subagents",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Environment => "Environment",
            Self::Changes => "Changes",
            Self::Context => "Context",
            Self::Subagents => "Subagents",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "environment" => Some(Self::Environment),
            "changes" => Some(Self::Changes),
            "context" => Some(Self::Context),
            "subagents" => Some(Self::Subagents),
            _ => None,
        }
    }

    pub fn section_key(self) -> String {
        format!("quick-view-section-{}", self.id_str())
    }

    pub fn header_key(self) -> String {
        match self {
            Self::Environment => crate::environment_ui::QV_CARD_ENV_KEY.to_owned(),
            Self::Changes => crate::environment_ui::QV_CARD_CHANGES_KEY.to_owned(),
            _ => format!("quick-view-header-{}", self.id_str()),
        }
    }

    pub fn grip_key(self) -> String {
        format!("quick-view-grip-{}", self.id_str())
    }
}

/// Saved Quick View card order and expanded set (`QuickViewLayout`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickViewLayout {
    pub order: Vec<QuickViewSectionId>,
    pub expanded: BTreeSet<QuickViewSectionId>,
}

impl Default for QuickViewLayout {
    fn default() -> Self {
        Self { order: QuickViewSectionId::ALL.to_vec(), expanded: BTreeSet::new() }
    }
}

impl QuickViewLayout {
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(raw) = raw else { return Self::default() };
        let Ok(value) = aiden_json::parse(raw) else { return Self::default() };
        let Some(obj) = value.as_object() else { return Self::default() };
        let mut order = Vec::new();
        if let Some(arr) = obj.get("order").and_then(Value::as_array) {
            for item in arr {
                if let Some(id) = item.as_str().and_then(QuickViewSectionId::parse)
                    && !order.contains(&id)
                {
                    order.push(id);
                }
            }
        }
        for id in QuickViewSectionId::ALL {
            if !order.contains(&id) {
                order.push(id);
            }
        }
        let mut expanded = BTreeSet::new();
        if let Some(exp) = obj.get("expanded").and_then(Value::as_object) {
            for (k, v) in exp {
                if v.as_bool() == Some(true)
                    && let Some(id) = QuickViewSectionId::parse(k)
                {
                    expanded.insert(id);
                }
            }
        }
        Self { order, expanded }
    }

    pub fn serialize(&self) -> String {
        let mut obj = Object::new();
        obj.insert("order".to_owned(), Value::Array(self.order.iter().map(|id| Value::from(id.id_str())).collect()));
        let mut exp = Object::new();
        for id in &self.expanded {
            exp.insert(id.id_str().to_owned(), Value::Bool(true));
        }
        obj.insert("expanded".to_owned(), Value::Object(exp));
        aiden_json::to_string(&Value::Object(obj))
    }

    pub fn is_expanded(&self, id: QuickViewSectionId) -> bool {
        self.expanded.contains(&id)
    }

    pub fn toggle_expanded(&mut self, id: QuickViewSectionId) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
    }

    /// `moveSection`: moves `id` to `to_visible_index` among `visible`, keeping hidden followers
    /// attached to the visible section they followed.
    pub fn move_section(
        &self,
        id: QuickViewSectionId,
        to_visible_index: usize,
        visible: &[QuickViewSectionId],
    ) -> Self {
        let is_slot = |entry: QuickViewSectionId| entry == id || visible.contains(&entry);
        let mut leading = Vec::new();
        let mut followers: std::collections::BTreeMap<QuickViewSectionId, Vec<QuickViewSectionId>> =
            std::collections::BTreeMap::new();
        let mut anchor: Option<QuickViewSectionId> = None;
        for &entry in &self.order {
            if is_slot(entry) {
                anchor = Some(entry);
                followers.insert(entry, Vec::new());
            } else if let Some(a) = anchor {
                followers.entry(a).or_default().push(entry);
            } else {
                leading.push(entry);
            }
        }
        let mut shown: Vec<QuickViewSectionId> =
            self.order.iter().copied().filter(|&entry| is_slot(entry) && entry != id).collect();
        let index = to_visible_index.min(shown.len());
        shown.insert(index, id);
        let mut order = leading;
        for entry in shown {
            order.push(entry);
            if let Some(rest) = followers.remove(&entry) {
                order.extend(rest);
            }
        }
        Self { order, expanded: self.expanded.clone() }
    }
}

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
}

/// `dragTargetIndex` (`quick-view-layout.ts`).
fn drag_target_index(rects: &[(f32, f32)], from: usize, dy: f32) -> usize {
    let Some(&(self_top, self_height)) = rects.get(from) else { return from };
    let top = self_top + dy;
    let bottom = top + self_height;
    for (index, &(r_top, r_height)) in rects.iter().enumerate().take(from) {
        if top < r_top + r_height / 2.0 {
            return index;
        }
    }
    let mut target = from;
    for (index, &(r_top, r_height)) in rects.iter().enumerate().skip(from + 1) {
        if bottom > r_top + r_height / 2.0 {
            target = index;
        }
    }
    target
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
    pub git_has_changes: bool,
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
        self.layout
            .order
            .iter()
            .copied()
            .filter(|id| match id {
                QuickViewSectionId::Environment => true,
                QuickViewSectionId::Changes => self.git_repo && self.git_has_changes,
                QuickViewSectionId::Context => has_context_pressure,
                QuickViewSectionId::Subagents => self.subagents_enabled && self.subagent_run_count > 0,
            })
            .collect()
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
                self.git_has_changes = summary.info.is_repo && (summary.info.uncommitted > 0 || summary.info.ahead > 0);
            }
            Err(_) => {
                self.git_repo = false;
                self.git_branch = None;
                self.git_has_changes = false;
            }
        }
        if let Some(draft) = &self.draft {
            let visible = self.visible_sections(false);
            if visible != draft.original {
                self.draft = None;
            }
        }
    }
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
        Platform::Linux => ExecPlatform::Linux,
        Platform::Other => ExecPlatform::Windows,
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

/// Polls Quick View's git status while open.
pub fn poll(s: &mut App) {
    if !s.environment_ui.quick_view_open {
        return;
    }
    let folder = active_workspace_info(s).map(|(_, _, path)| path);
    let now_ms = s.now();
    let git = git_service_for(s);
    s.quick_view.refresh_git(folder.as_deref(), &git, now_ms, false);
}

/// Called when Quick View opens or closes: persists the preference and drops any held card.
/// Opening reads Git at once and focuses the first card's header.
pub fn on_open_changed(s: &mut App, open: bool, tx: &mut Tx) {
    s.quick_view.draft = None;
    s.quick_view.drag = None;
    ui_state::persist(s, QUICK_VIEW_OPEN_STORAGE_KEY, if open { "true" } else { "false" });
    if open {
        let folder = active_workspace_info(s).map(|(_, _, path)| path);
        let now_ms = s.now();
        let git = git_service_for(s);
        s.quick_view.refresh_git(folder.as_deref(), &git, now_ms, true);
        let visible = s.quick_view.visible_sections(has_context_pressure(s));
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

/// Quick View's live status line and its cards (`environment-panel.tsx` `QuickViewCards`),
/// drawn inside the Quick View surface that [`crate::environment_ui`] places.
pub fn cards(s: &App, cx: &Cx<App>) -> Option<El> {
    let (_ws_id, ws_name, ws_folder) = active_workspace_info(s)?;
    let (p, t, m) = kit(s);
    let context_visible = has_context_pressure(s);
    let visible = s.quick_view.visible_sections(context_visible);
    let shown = s.quick_view.shown_sections(context_visible);
    let rects: Vec<(f32, f32)> =
        visible.iter().map(|id| cx.window_layout(&id.section_key()).map_or((0.0, 44.0), |r| (r[1], r[3]))).collect();

    let mut cards = col().key("quick-view-cards").w_full().gap(8.0);
    for id in shown {
        let collapsed = !s.quick_view.layout.is_expanded(id);
        let held = s.quick_view.draft.as_ref().is_some_and(|d| d.id == id);
        let dragging = s.quick_view.drag.as_ref().is_some_and(|d| d.id == id);
        let visible_index = visible.iter().position(|&v| v == id).unwrap_or(0);

        let (summary_text, summary_a11y) = match id {
            QuickViewSectionId::Environment => (s.quick_view.git_branch.clone(), s.quick_view.git_branch.clone()),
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
            .on_press_tx(move |s: &mut App, _tx| {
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
            .drag_threshold(4.0)
            .on_drag(move |s: &mut App, drag: &mut Drag, tx: &mut Tx| match drag.phase {
                Phase::Down => {
                    if let Some(current) = s.quick_view.draft.take()
                        && current.id == id
                    {
                        s.quick_view.announcement = reorder_message(
                            ReorderMessageKind::Cancel,
                            id.title(),
                            current.position(true),
                            drag_visible.len(),
                        );
                    }
                    s.quick_view.drag =
                        Some(PointerDrag { id, from: visible_index, rects: drag_rects.clone(), target: visible_index });
                }
                Phase::Move => {
                    if let Some(active) = &mut s.quick_view.drag
                        && active.id == id
                    {
                        active.target = drag_target_index(&active.rects, active.from, drag.dy);
                    }
                }
                Phase::Up => {
                    let cancelled = drag.cancelled();
                    if let Some(active) = s.quick_view.drag.take()
                        && active.id == id
                        && !cancelled
                    {
                        let target = drag_target_index(&active.rects, active.from, drag.dy);
                        if target != active.from {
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

    Some(col().key("quick-view-cards-list").w_full().gap(8.0).child(status).child(cards))
}

/// A row in an open card: a full-width transparent button that hands focus to its tool.
fn card_row(key: &'static str, label: String, s: &App, on: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let (p, t, m) = kit(s);
    Button::<App>::new(key, label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(s.environment_ui.git_busy)
        .reduced(m.reduced)
        .on_press(on)
        .build(&p, &t)
        .press_on_return()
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
    use crate::environment_ui::{
        BRANCH_SEARCH_KEY, QV_ROW_BRANCH_KEY, QV_ROW_CHANGES_KEY, QV_ROW_COMPARE_KEY, QV_ROW_FILES_KEY, ReviewSubtab,
    };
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
                    .on_press_tx(|s: &mut App, tx| {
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
                let trigger = overview_row(QV_ROW_BRANCH_KEY, aria, s.environment_ui.git_busy, &p)
                    .help(match &summary {
                        Some(summary) => format!("{branch} \u{b7} {summary}"),
                        None => branch.clone(),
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
                body = body.child(trigger.on_press_tx(|s: &mut App, tx| {
                    if s.environment_ui.git_busy {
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
        QuickViewSectionId::Changes => {
            let probe = &s.environment_ui.git_probe;
            let summary = changes_summary_label(probe.changed_files, probe.additions, probe.deletions);
            Some(
                body.child(card_row(QV_ROW_CHANGES_KEY, format!("Changes, {summary}"), s, |s, tx| {
                    s.show_environment_tools(
                        TopBarToolTab::Review,
                        Some(ReviewSubtab::Changes),
                        Some(QV_ROW_CHANGES_KEY.to_owned()),
                        tx,
                    );
                }))
                .child(card_row(QV_ROW_COMPARE_KEY, "Compare branch".to_owned(), s, |s, tx| {
                    s.show_environment_tools(
                        TopBarToolTab::Review,
                        Some(ReviewSubtab::Compare),
                        Some(QV_ROW_COMPARE_KEY.to_owned()),
                        tx,
                    );
                })),
            )
        }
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
