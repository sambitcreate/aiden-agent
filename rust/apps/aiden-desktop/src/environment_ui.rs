//! Unified Environment work surface, Quick View, Git branch picker, Files editor (with
//! live agent-edit refresh and GuardedHistory unsaved-edit blocking), Context inspector,
//! and Workspace settings dialog (`renderer/components/environment-panel.tsx`,
//! `renderer/lib/environment-panel-layout.ts`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_icons::lucide;
use aiden_json::{Object, Value};
use aiden_shell::host::{GitInfo, TopBarToolTab, TopBarTools, WorkspaceChipAction, WorkspaceChipMenuInfo};
use aiden_shell::look::HEADER_BAND;
use aiden_shell::top_bar::{ENVIRONMENT_TOGGLE_KEY, QUICK_VIEW_TOGGLE_KEY};
use aiden_shell_core::history::BlockerId;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::{Pal, Type};
use rune::{El, Key, Orientation, TextEdit, Tx, col, el, row, text, text_input};

use crate::app::App;
use crate::hosts::kit;
use crate::ui_state;

/// Default width when side-by-side (`DEFAULT_PANEL_WIDTH`).
pub const DEFAULT_PANEL_WIDTH: f32 = 560.0;
/// Minimum width (`MIN_PANEL_WIDTH`).
pub const MIN_PANEL_WIDTH: f32 = 480.0;
/// Maximum width (`MAX_PANEL_WIDTH`).
pub const MAX_PANEL_WIDTH: f32 = 720.0;
/// Minimum conversation column kept beside an inline panel (`MIN_CONVERSATION_WIDTH`).
pub const MIN_CONVERSATION_WIDTH: f32 = 560.0;
/// Edge gutter when floating (`PANEL_EDGE_GUTTER`).
pub const PANEL_EDGE_GUTTER: f32 = 44.0;
/// Keyboard resize step (`ArrowLeft` / `ArrowRight`).
pub const RESIZE_STEP: f32 = 16.0;
/// Quick View nominal width (`QUICK_VIEW_WIDTH`).
pub const QUICK_VIEW_WIDTH: f32 = 380.0;
/// Gap between docked surfaces (`SURFACE_GAP`).
pub const SURFACE_GAP: f32 = 12.0;
/// Below this column width the chat stops making room and Quick View floats over it (`MIN_DOCKED_CHAT_COLUMN_WIDTH`).
pub const MIN_DOCKED_CHAT_COLUMN_WIDTH: f32 = 560.0;

pub const ENVIRONMENT_OPEN_STORAGE_KEY: &str = "aiden-agent.environment.open";
pub const ENVIRONMENT_WIDTH_STORAGE_KEY: &str = "aiden-agent.environment.width";
pub const ENVIRONMENT_TABS_STORAGE_KEY: &str = "aiden-agent.environment.open-tabs-v1";
pub const ENVIRONMENT_TAB_STORAGE_KEY: &str = "aiden-agent.environment.tab";

pub const TOOLS_SURFACE_KEY: &str = "environment-tools-surface";
pub const ENVIRONMENT_PANEL_KEY: &str = TOOLS_SURFACE_KEY;
pub const TOOLS_HEADER_KEY: &str = "environment-tools-header";
pub const ENVIRONMENT_RESIZE_KEY: &str = "environment-resize";
pub const ENVIRONMENT_SURFACE_MODE_KEY: &str = "environment-surface-mode";
pub const QUICK_VIEW_SURFACE_KEY: &str = "environment-quick-view";
pub const TAB_NEW_KEY: &str = "environment-tab-new";
pub const TAB_FILES_KEY: &str = "environment-tab-files";
pub const TAB_REVIEW_KEY: &str = "environment-tab-review";
pub const TAB_BROWSER_KEY: &str = "environment-tab-browser";
pub const TAB_CONTEXT_KEY: &str = "environment-tab-context";
pub const TAB_TERMINAL_KEY: &str = "environment-tab-terminal";
pub const CLOSE_ENV_KEY: &str = "environment-close-btn";
pub const QV_CARD_ENV_KEY: &str = "qv-card-environment";
pub const QV_CARD_CHANGES_KEY: &str = "qv-card-changes";
pub const QV_ROW_FILES_KEY: &str = "qv-row-files";
pub const QV_ROW_BRANCH_KEY: &str = "qv-row-branch";
pub const QV_ROW_CHANGES_KEY: &str = "qv-row-changes";
pub const QV_ROW_COMPARE_KEY: &str = "qv-row-compare";
pub const QV_CHANGES_SIDEBAR_KEY: &str = "qv-changes-sidebar";
pub const BRANCH_SEARCH_KEY: &str = "branch-search-input";
pub const NEW_BRANCH_NAME_KEY: &str = "new-branch-name-input";
pub const FILE_EDITOR_KEY: &str = "file-editor-input";
pub const FILE_SAVE_KEY: &str = "file-save-btn";
pub const FILE_REFRESH_KEY: &str = "files-refresh-btn";
pub const WS_SETTINGS_DIALOG_KEY: &str = "workspace-settings-dialog";
pub const WS_SETTINGS_ACCESS_KEY: &str = "workspace-settings-access";
pub const WS_SETTINGS_DONE_KEY: &str = "workspace-settings-done";

/// Tabs hosted in the Environment work surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum EnvironmentTab {
    #[default]
    NewTab,
    Files,
    Review,
    Browser,
    Context,
    Terminal,
}

impl EnvironmentTab {
    pub const fn id(self) -> &'static str {
        match self {
            Self::NewTab => "new-tab",
            Self::Files => "files",
            Self::Review => "review",
            Self::Browser => "browser",
            Self::Context => "context",
            Self::Terminal => "terminal",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::NewTab => "New tab",
            Self::Files => "Files",
            Self::Review => "Changes",
            Self::Browser => "Browser",
            Self::Context => "Context",
            Self::Terminal => "Terminal",
        }
    }

    pub const fn tab_key(self) -> &'static str {
        match self {
            Self::NewTab => TAB_NEW_KEY,
            Self::Files => TAB_FILES_KEY,
            Self::Review => TAB_REVIEW_KEY,
            Self::Browser => TAB_BROWSER_KEY,
            Self::Context => TAB_CONTEXT_KEY,
            Self::Terminal => TAB_TERMINAL_KEY,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "new-tab" => Some(Self::NewTab),
            "files" => Some(Self::Files),
            "review" | "changes" => Some(Self::Review),
            "browser" => Some(Self::Browser),
            "context" => Some(Self::Context),
            "terminal" => Some(Self::Terminal),
            _ => None,
        }
    }

    pub const fn from_top_bar(tab: TopBarToolTab) -> Self {
        match tab {
            TopBarToolTab::Files => Self::Files,
            TopBarToolTab::Review => Self::Review,
            TopBarToolTab::Browser => Self::Browser,
            TopBarToolTab::Context => Self::Context,
        }
    }

    pub const fn to_top_bar(self) -> Option<TopBarToolTab> {
        match self {
            Self::NewTab | Self::Terminal => None,
            Self::Files => Some(TopBarToolTab::Files),
            Self::Review => Some(TopBarToolTab::Review),
            Self::Browser => Some(TopBarToolTab::Browser),
            Self::Context => Some(TopBarToolTab::Context),
        }
    }
}

/// Surface layout mode (`EnvironmentSurfaceMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentSurfaceMode {
    Closed,
    ToolsPinned,
    ToolsFloating,
}

impl EnvironmentSurfaceMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::ToolsPinned => "tools-pinned",
            Self::ToolsFloating => "tools-floating",
        }
    }
}

/// Resolved layout for the panel at a given container width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelLayout {
    pub width: f32,
    pub inline: bool,
    pub min: f32,
    pub max: f32,
}

/// `resolveEnvironmentPanelLayout` (`environment-panel-layout.ts`).
pub fn resolve_panel_layout(preferred_width: f32, container_width: f32) -> PanelLayout {
    let available = (container_width - PANEL_EDGE_GUTTER).max(0.0);
    let min_panel = if available > 0.0 { MIN_PANEL_WIDTH.min(available) } else { MIN_PANEL_WIDTH };
    let can_inline = container_width - min_panel >= MIN_CONVERSATION_WIDTH;
    let max_cap = if can_inline {
        MAX_PANEL_WIDTH.min((container_width - MIN_CONVERSATION_WIDTH).max(0.0))
    } else if available > 0.0 {
        MAX_PANEL_WIDTH.min(available)
    } else {
        MAX_PANEL_WIDTH
    };
    let min = MIN_PANEL_WIDTH.min(max_cap);
    let width = preferred_width.clamp(min, max_cap);
    PanelLayout { width, inline: can_inline, min, max: max_cap }
}

/// `resolveChatCardInset` (`environment-panel-layout.ts`): how far the centered chat column must
/// yield on the right so Quick View docks beside it on a narrower window, or 0 when the card fits
/// beside the centered column or when docking would leave less than `min_column_width`.
pub fn resolve_chat_card_inset(
    chat_width: f32,
    max_column_width: f32,
    card_inset: f32,
    content_gutter: f32,
    gap: f32,
    min_column_width: f32,
) -> f32 {
    if chat_width <= 0.0 || card_inset <= 0.0 {
        return 0.0;
    }
    let limit = chat_width - card_inset - gap + content_gutter;
    let centered_right = (chat_width + max_column_width.min(chat_width)) / 2.0;
    if centered_right <= limit {
        return 0.0;
    }
    let inset = (chat_width + max_column_width - 2.0 * limit).min(chat_width - limit).max(0.0);
    let column = max_column_width.min(chat_width - inset);
    if column < min_column_width { 0.0 } else { inset.ceil() }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrontSurface {
    #[default]
    Tools,
    QuickView,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReviewSubtab {
    #[default]
    Changes,
    Compare,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceGitProbe {
    pub folder: Option<String>,
    pub is_repo: bool,
    pub branch: Option<String>,
    pub detached: bool,
    pub github_url: Option<String>,
    pub branches: Vec<String>,
    pub changed_files: usize,
    pub additions: usize,
    pub deletions: usize,
}

impl WorkspaceGitProbe {
    pub fn to_git_info(&self) -> GitInfo {
        GitInfo { is_repo: self.is_repo, branch: self.branch.clone(), detached: self.detached }
    }
}

/// All Environment / Quick View / Files editor / Context / Workspace settings UI state owned by [`App`].
#[derive(Clone, Debug)]
pub struct EnvironmentUi {
    pub quick_view_open: bool,
    pub tools_open: bool,
    pub width: f32,
    pub open_tabs: Vec<EnvironmentTab>,
    pub active_tab: EnvironmentTab,
    pub review_subtab: ReviewSubtab,
    pub front_surface: FrontSurface,
    pub terminal_open: bool,
    pub quick_view_expanded: BTreeSet<String>,
    /// Element key that opened the tools surface (for focus restoration on close).
    pub tools_opener: Option<String>,
    /// Element key that opened Quick View (defaults to `QUICK_VIEW_TOGGLE_KEY`).
    pub quick_view_opener: Option<String>,
    /// True while a Git mutation (branch checkout/create) is in flight.
    pub git_busy: bool,
    /// Test hook: when true, branch checkout enters `git_busy` and waits for `finish_held_git_checkout`.
    pub hold_next_checkout: bool,
    pub held_checkout_branch: Option<String>,
    /// Cached Git probe for the active workspace folder.
    pub git_probe: WorkspaceGitProbe,
    /// A background `workspace_line_counts` read is running; `line_counts_stale` asks for another.
    pub line_counts_in_flight: bool,
    pub line_counts_stale: bool,
    /// Branch picker popover state.
    pub branch_picker_open: bool,
    pub branch_search: TextEdit,
    pub create_branch_open: bool,
    pub new_branch_name: TextEdit,
    /// Files tab state.
    pub files_workspace_folder: Option<PathBuf>,
    pub files_list: Vec<String>,
    pub open_file: Option<String>,
    pub file_editor: TextEdit,
    pub file_saved_content: String,
    pub file_load_error: Option<String>,
    pub file_dirty: bool,
    pub file_saved_notice: bool,
    pub unsaved_nav_warning: bool,
    pub nav_blocker_id: Option<BlockerId>,
    pub dirty_flag: Arc<AtomicBool>,
    /// Workspace settings dialog state.
    pub workspace_settings_open: bool,
    pub workspace_settings_workspace_id: Option<String>,
    pub workspace_settings_ui: aiden_feature_settings::workspace_settings::WorkspaceSettingsUi,
    pub workspace_settings_dialog: DialogState,
    pub workspace_settings_access_open: bool,
    /// The workspace approvals mode chooser is open (`WorkspaceApprovalFields`' `Select`).
    pub workspace_settings_approvals_open: bool,
    /// Test/runtime override: trigger element removed from DOM (falls back focus to app root).
    pub hide_environment_toggle: bool,
}

impl Default for EnvironmentUi {
    fn default() -> Self {
        Self {
            quick_view_open: false,
            tools_open: false,
            width: DEFAULT_PANEL_WIDTH,
            open_tabs: vec![EnvironmentTab::NewTab],
            active_tab: EnvironmentTab::NewTab,
            review_subtab: ReviewSubtab::default(),
            front_surface: FrontSurface::default(),
            terminal_open: false,
            quick_view_expanded: BTreeSet::new(),
            tools_opener: None,
            quick_view_opener: None,
            git_busy: false,
            hold_next_checkout: false,
            held_checkout_branch: None,
            git_probe: WorkspaceGitProbe::default(),
            line_counts_in_flight: false,
            line_counts_stale: false,
            branch_picker_open: false,
            branch_search: TextEdit::default(),
            create_branch_open: false,
            new_branch_name: TextEdit::default(),
            files_workspace_folder: None,
            files_list: Vec::new(),
            open_file: None,
            file_editor: TextEdit::default(),
            file_saved_content: String::new(),
            file_load_error: None,
            file_dirty: false,
            file_saved_notice: false,
            unsaved_nav_warning: false,
            nav_blocker_id: None,
            dirty_flag: Arc::new(AtomicBool::new(false)),
            workspace_settings_open: false,
            workspace_settings_workspace_id: None,
            workspace_settings_ui: aiden_feature_settings::workspace_settings::WorkspaceSettingsUi::default(),
            workspace_settings_dialog: DialogState::default(),
            workspace_settings_access_open: false,
            workspace_settings_approvals_open: false,
            hide_environment_toggle: false,
        }
    }
}

impl EnvironmentUi {
    /// Restores persisted Environment and Quick View open/width/tab state from `rust-ui-state.json`.
    pub fn restore(saved: &Object) -> Self {
        let mut state =
            Self { quick_view_open: crate::quick_view::QuickViewState::saved_open(saved), ..Self::default() };
        if let Some(open) = saved.get(ENVIRONMENT_OPEN_STORAGE_KEY).and_then(Value::as_str) {
            state.tools_open = open == "1";
        }
        if let Some(width) = saved
            .get(ENVIRONMENT_WIDTH_STORAGE_KEY)
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|w| w.is_finite() && *w >= 200.0 && *w <= 1200.0)
        {
            state.width = width;
        }
        if let Some(tabs_raw) = saved.get(ENVIRONMENT_TABS_STORAGE_KEY).and_then(Value::as_str) {
            let mut parsed: Vec<EnvironmentTab> = Vec::new();
            for part in tabs_raw.split(',') {
                if let Some(tab) = EnvironmentTab::parse(part)
                    && !parsed.contains(&tab)
                {
                    parsed.push(tab);
                }
            }
            if !parsed.is_empty() {
                state.open_tabs = parsed;
            }
        }
        if let Some(active) =
            saved.get(ENVIRONMENT_TAB_STORAGE_KEY).and_then(Value::as_str).and_then(EnvironmentTab::parse)
        {
            state.active_tab = active;
        } else if let Some(&last) = state.open_tabs.last() {
            state.active_tab = last;
        }
        state
    }

    pub fn surface_mode(&self, container_width: f32) -> EnvironmentSurfaceMode {
        if !self.tools_open {
            return EnvironmentSurfaceMode::Closed;
        }
        if resolve_panel_layout(self.width, container_width).inline {
            EnvironmentSurfaceMode::ToolsPinned
        } else {
            EnvironmentSurfaceMode::ToolsFloating
        }
    }

    pub fn is_stacked(&self, viewport_w: f32) -> bool {
        !resolve_panel_layout(self.width, viewport_w).inline
    }

    pub fn is_docked(&self, viewport_w: f32) -> bool {
        self.tools_open && !self.is_stacked(viewport_w)
    }

    /// Whether the Environment tools surface is actively presented (open and not covered by Quick View).
    pub fn tools_presented(&self, viewport_w: f32) -> bool {
        if !self.tools_open {
            return false;
        }
        if self.is_stacked(viewport_w) && self.quick_view_open && self.front_surface == FrontSurface::QuickView {
            return false;
        }
        true
    }

    /// Whether Quick View is currently visible (open and not hidden behind Tools when stacked).
    pub fn quick_view_visible(&self, viewport_w: f32) -> bool {
        if !self.quick_view_open {
            return false;
        }
        if self.is_stacked(viewport_w) && self.tools_open && self.front_surface == FrontSurface::Tools {
            return false;
        }
        true
    }

    /// Whether Tools surface is mounted but inert (covered by Quick View when stacked).
    pub fn tools_inert(&self, viewport_w: f32) -> bool {
        self.tools_open && !self.tools_presented(viewport_w)
    }

    /// Quick View's rendered width and distance from the right edge of the chat area.
    pub fn quick_view_card_inset(&self, viewport_w: f32) -> f32 {
        if !self.quick_view_visible(viewport_w) {
            return 0.0;
        }
        let width = QUICK_VIEW_WIDTH.min((viewport_w - 24.0).max(0.0));
        width + SURFACE_GAP
    }
}

/// Parses a `github.com` canonical URL from an `origin` remote URL (`https://github.com/o/r.git`
/// or `git@github.com:o/r.git`).
pub fn github_url_from_remote(remote: &str) -> Option<String> {
    let trimmed = remote.trim();
    let rest = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("git@github.com:"))
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.strip_suffix(".git").unwrap_or(rest).trim_end_matches('/');
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if parts.next().is_some()
        || owner.is_empty()
        || name.is_empty()
        || owner.starts_with('.')
        || name == "."
        || name == ".."
    {
        return None;
    }
    let valid_seg = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !valid_seg(owner) || !valid_seg(name) {
        return None;
    }
    Some(format!("https://github.com/{owner}/{name}"))
}

fn run_git(folder: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").arg("-C").arg(folder).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn parse_numstat(output: &str) -> (usize, usize) {
    let mut add = 0usize;
    let mut del = 0usize;
    for line in output.lines() {
        let mut parts = line.split('\t');
        let Some(a) = parts.next() else { continue };
        let Some(d) = parts.next() else { continue };
        if let Ok(n) = a.trim().parse::<usize>() {
            add += n;
        }
        if let Ok(n) = d.trim().parse::<usize>() {
            del += n;
        }
    }
    (add, del)
}

/// Probes Git repository state for `folder`.
pub fn probe_git_info(folder: &Path) -> WorkspaceGitProbe {
    let folder_str = folder.to_string_lossy().into_owned();
    let is_repo = run_git(folder, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true");
    if !is_repo {
        return WorkspaceGitProbe { folder: Some(folder_str), is_repo: false, ..Default::default() };
    }
    let (branch, detached) = match run_git(folder, &["symbolic-ref", "--short", "HEAD"]) {
        Some(b) if !b.is_empty() => (Some(b), false),
        _ => (None, true),
    };
    let github_url = run_git(folder, &["remote", "get-url", "origin"]).and_then(|u| github_url_from_remote(&u));
    let branches = run_git(folder, &["branch", "--format=%(refname:short)"])
        .map(|out| out.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect())
        .unwrap_or_default();
    let porcelain = run_git(folder, &["status", "--porcelain"]).unwrap_or_default();
    let changed_files = porcelain.lines().filter(|l| !l.trim().is_empty()).count();
    // Line totals are read off the UI thread by `refresh_workspace_line_counts`.
    WorkspaceGitProbe {
        folder: Some(folder_str),
        is_repo: true,
        branch,
        detached,
        github_url,
        branches,
        changed_files,
        additions: 0,
        deletions: 0,
    }
}

/// Known line totals of the working tree against `HEAD`: `git diff HEAD --numstat` plus the lines of
/// untracked text files (the Changes card's `+N −N`). Runs git and reads files, so call it off the UI thread.
pub fn workspace_line_counts(folder: &Path) -> (usize, usize) {
    let (mut additions, deletions) =
        run_git(folder, &["diff", "HEAD", "--numstat"]).map(|o| parse_numstat(&o)).unwrap_or((0, 0));
    let untracked = run_git(folder, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    for rel in untracked.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(content) = std::fs::read_to_string(folder.join(rel)) {
            additions += content.lines().count();
        }
    }
    (additions, deletions)
}

fn list_workspace_files(folder: &Path) -> Vec<String> {
    let Ok(read_dir) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        names.push(name);
    }
    names.sort();
    names
}

impl App {
    fn persist_environment_state(&mut self) {
        let open = if self.environment_ui.tools_open { "1" } else { "0" };
        let width = format!("{}", self.environment_ui.width.round() as i32);
        let tabs = self.environment_ui.open_tabs.iter().map(|t| t.id()).collect::<Vec<_>>().join(",");
        let active = self.environment_ui.active_tab.id().to_owned();
        ui_state::persist(self, ENVIRONMENT_OPEN_STORAGE_KEY, open);
        ui_state::persist(self, ENVIRONMENT_WIDTH_STORAGE_KEY, &width);
        ui_state::persist(self, ENVIRONMENT_TABS_STORAGE_KEY, &tabs);
        ui_state::persist(self, ENVIRONMENT_TAB_STORAGE_KEY, &active);
    }

    fn active_environment_folder(&self) -> Option<PathBuf> {
        let ws = self.top_bar_workspace_entry().or_else(|| {
            crate::workspaces::effective_composer_workspace_id(self)
                .and_then(|id| self.workspaces.iter().find(|w| w.id == id))
        })?;
        if ws.no_workspace {
            return None;
        }
        let folder = ws.folder_path.as_deref().filter(|p| !p.is_empty())?;
        Some(PathBuf::from(folder))
    }

    /// Returns the workspace permission (`"full"`, `"ask"`, `"none"`) for `workspace_id`.
    pub fn workspace_permission_for(&self, workspace_id: &str) -> String {
        self.services
            .stores
            .local
            .load()
            .ok()
            .and_then(|doc| {
                doc.get("workspaces")?
                    .as_array()?
                    .iter()
                    .find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))?
                    .get("permission")?
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "full".to_owned())
    }

    /// Updates the workspace permission in `<userData>/config.json` and refreshes state.
    pub fn set_workspace_permission(&mut self, workspace_id: &str, permission: &str) {
        let ws_id = workspace_id.to_owned();
        let perm = permission.to_owned();
        drop(self.services.stores.local.mutate(move |doc| {
            if let Some(list) = doc.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut)
            {
                for entry in list {
                    if entry.get("id").and_then(Value::as_str) == Some(ws_id.as_str())
                        && let Some(obj) = entry.as_object_mut()
                    {
                        obj.insert("permission", Value::from(perm.as_str()));
                    }
                }
            }
            Ok(())
        }));
        self.workspace_access_changed(workspace_id, permission);
        self.reload_workspaces();
        self.sync();
    }

    /// Refreshes the cached Git probe for the active workspace folder.
    pub fn refresh_workspace_git_probe(&mut self) {
        let ws = self.top_bar_workspace_entry().cloned();
        let Some(ws) = ws else {
            self.environment_ui.git_probe = WorkspaceGitProbe::default();
            return;
        };
        let access = self.workspace_permission_for(&ws.id) != "none";
        let Some(folder) = ws.folder_path.as_deref().filter(|p| !p.is_empty() && !ws.no_workspace && access) else {
            self.environment_ui.git_probe = WorkspaceGitProbe::default();
            return;
        };
        let previous = std::mem::take(&mut self.environment_ui.git_probe);
        let mut probe = probe_git_info(Path::new(folder));
        if probe.folder == previous.folder && probe.changed_files > 0 {
            // Keep the last known totals until the background read below answers.
            probe.additions = previous.additions;
            probe.deletions = previous.deletions;
        }
        self.environment_ui.git_probe = probe;
        self.refresh_workspace_line_counts();
    }

    /// Reads the Changes line totals for the probed folder on a background thread; the answer
    /// arrives as [`crate::app::AppEvent::WorkspaceLineCounts`]. At most one read runs at a time.
    pub fn refresh_workspace_line_counts(&mut self) {
        let probe = &self.environment_ui.git_probe;
        let Some(folder) = probe.folder.clone().filter(|_| probe.is_repo && probe.changed_files > 0) else {
            return;
        };
        if self.environment_ui.line_counts_in_flight {
            self.environment_ui.line_counts_stale = true;
            return;
        }
        self.environment_ui.line_counts_in_flight = true;
        self.environment_ui.line_counts_stale = false;
        let ui = self.services.ui.clone();
        std::thread::spawn(move || {
            let (additions, deletions) = workspace_line_counts(Path::new(&folder));
            ui.send(crate::app::UiEvent::App(crate::app::AppEvent::WorkspaceLineCounts {
                folder,
                additions,
                deletions,
            }));
        });
    }

    /// Applies a background line-count answer when it still matches the probed folder.
    pub fn apply_workspace_line_counts(&mut self, folder: &str, additions: usize, deletions: usize) {
        self.environment_ui.line_counts_in_flight = false;
        if self.environment_ui.git_probe.folder.as_deref() == Some(folder) {
            self.environment_ui.git_probe.additions = additions;
            self.environment_ui.git_probe.deletions = deletions;
        }
        if std::mem::take(&mut self.environment_ui.line_counts_stale) {
            self.refresh_workspace_line_counts();
        }
    }

    /// Builds [`WorkspaceChipMenuInfo`] for `ChatTopBarHost`.
    pub fn workspace_chip_menu_info(&self) -> Option<WorkspaceChipMenuInfo> {
        let ws = self.top_bar_workspace_entry()?;
        let access = self.workspace_permission_for(&ws.id) != "none";
        let github_url = if access && self.environment_ui.git_probe.is_repo {
            self.environment_ui.git_probe.github_url.clone()
        } else {
            None
        };
        Some(WorkspaceChipMenuInfo {
            github_url,
            can_open_terminal: access && ws.folder_path.is_some() && !ws.no_workspace,
            has_own_settings: !ws.no_workspace,
        })
    }

    /// Available width for the chat + Environment panel container (viewport minus open sidebar).
    pub fn environment_container_width(&self) -> f32 {
        let vw = self.viewport().0;
        let sidebar_w = if self.shell.split.state().collapsed { 0.0 } else { self.shell.split.width() };
        (vw - sidebar_w).max(0.0)
    }

    /// Builds [`TopBarTools`] for `ChatTopBarHost`.
    pub fn top_bar_tools(&self) -> Option<TopBarTools> {
        let ws = self.top_bar_workspace_entry();
        let has_workspace = ws.is_some();
        let has_folder = ws.is_some_and(|w| w.folder_path.as_deref().is_some_and(|p| !p.is_empty()) && !w.no_workspace);
        let has_folder_access = ws.is_some_and(|w| has_folder && self.workspace_permission_for(&w.id) != "none");
        let is_repo = has_folder_access && self.environment_ui.git_probe.is_repo;
        let cw = self.environment_container_width();
        Some(TopBarTools {
            has_workspace,
            has_folder,
            has_folder_access,
            is_repo,
            quick_view_open: self.environment_ui.quick_view_open,
            environment_open: self.environment_ui.tools_open,
            tools_presented: self.environment_ui.tools_presented(cw),
            active_tab: self.environment_ui.active_tab.to_top_bar(),
            terminal_open: self.terminal.is_open(),
            git_busy: self.environment_ui.git_busy,
        })
    }

    /// Handles an item picked from the workspace chip dropdown menu.
    pub fn handle_workspace_chip_action(&mut self, action: WorkspaceChipAction, tx: &mut Tx) {
        let Some(ws) = self.top_bar_workspace_entry().cloned() else { return };
        match action {
            WorkspaceChipAction::OpenFolder => {
                if let Some(folder) = ws.folder_path.as_deref() {
                    drop(self.env.opener.open(aiden_core::OpenRequest::Reveal(PathBuf::from(folder))));
                }
            }
            WorkspaceChipAction::OpenInTerminal => {
                if !self.terminal.is_open() {
                    crate::terminal::open(self, tx);
                }
            }
            WorkspaceChipAction::OpenOnGitHub => {
                if let Some(url) = self.environment_ui.git_probe.github_url.clone() {
                    drop(self.env.opener.open(aiden_core::OpenRequest::Url(url)));
                }
            }
            WorkspaceChipAction::CopyFolderPath => {
                if let Some(folder) = ws.folder_path {
                    tx.copy(folder);
                }
            }
            WorkspaceChipAction::CopyBranchName => {
                if let Some(branch) = self.environment_ui.git_probe.branch.clone() {
                    tx.copy(branch);
                }
            }
            WorkspaceChipAction::OpenWorkspaceSettings => {
                self.open_workspace_settings_for(&ws.id, Some("workspace-chip"));
            }
        }
    }

    pub fn toggle_quick_view(&mut self, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        if self.environment_ui.quick_view_open {
            self.close_quick_view(tx);
        } else {
            self.refresh_workspace_git_probe();
            self.environment_ui.quick_view_open = true;
            self.environment_ui.front_surface = FrontSurface::QuickView;
            self.environment_ui.quick_view_opener = Some(QUICK_VIEW_TOGGLE_KEY.to_owned());
            // Persists the open state, reads Git and focuses the first card's header.
            crate::quick_view::on_open_changed(self, true, tx);
        }
    }

    pub fn close_quick_view(&mut self, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        self.environment_ui.quick_view_open = false;
        crate::quick_view::on_open_changed(self, false, tx);
        self.environment_ui.branch_picker_open = false;
        self.environment_ui.create_branch_open = false;
        if self.environment_ui.tools_open {
            self.environment_ui.front_surface = FrontSurface::Tools;
        }
        let target = self.environment_ui.quick_view_opener.take().unwrap_or_else(|| QUICK_VIEW_TOGGLE_KEY.to_owned());
        tx.focus(target, true);
    }

    /// Toggles the Environment work surface open/closed. Reopening lands on the `New tab` launcher
    /// while preserving previously open tool tabs (matching TS `environment.toggle`).
    pub fn toggle_environment_panel(&mut self, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        if self.environment_ui.tools_open {
            self.close_environment_panel(tx);
        } else {
            self.refresh_workspace_git_probe();
            self.environment_ui.tools_open = true;
            self.environment_ui.active_tab = EnvironmentTab::NewTab;
            if self.environment_ui.open_tabs.is_empty() {
                self.environment_ui.open_tabs.push(EnvironmentTab::NewTab);
            }
            self.environment_ui.front_surface = FrontSurface::Tools;
            self.environment_ui.tools_opener = Some(ENVIRONMENT_TOGGLE_KEY.to_owned());
            self.refresh_workspace_files();
            self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
            self.persist_environment_state();
        }
    }

    pub fn activate_workspace_tool(&mut self, tab: TopBarToolTab, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        let cw = self.environment_container_width();
        let target = EnvironmentTab::from_top_bar(tab);
        let showing = self.environment_ui.tools_presented(cw) && self.environment_ui.active_tab == target;
        if showing {
            self.close_environment_panel(tx);
        } else {
            self.show_environment_tools(tab, None, Some(aiden_shell::top_bar::tool_button_key(tab)), tx);
        }
    }

    pub fn show_environment_tools(
        &mut self,
        tab: TopBarToolTab,
        review_subtab: Option<ReviewSubtab>,
        opener: Option<String>,
        tx: &mut Tx,
    ) {
        if self.environment_ui.git_busy {
            return;
        }
        self.refresh_workspace_git_probe();
        let env_tab = EnvironmentTab::from_top_bar(tab);
        self.environment_ui.tools_open = true;
        self.environment_ui.open_tabs.retain(|t| *t != EnvironmentTab::NewTab);
        if !self.environment_ui.open_tabs.contains(&env_tab) {
            self.environment_ui.open_tabs.push(env_tab);
        }
        self.environment_ui.active_tab = env_tab;
        if let Some(sub) = review_subtab {
            self.environment_ui.review_subtab = sub;
        }
        self.environment_ui.front_surface = FrontSurface::Tools;
        if opener.is_some() {
            self.environment_ui.tools_opener = opener;
        }
        if env_tab == EnvironmentTab::Files {
            self.refresh_workspace_files();
        }
        self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
        self.persist_environment_state();
        tx.focus(env_tab.tab_key(), true);
    }

    /// Opens or focuses an Environment tab (including `NewTab` and `Terminal`).
    pub fn open_environment_tab(&mut self, tab: EnvironmentTab, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        if tab == EnvironmentTab::Terminal {
            self.open_environment_terminal_tab(tx);
            crate::terminal::reveal_in_side_panel(self, tx);
            return;
        }
        match tab.to_top_bar() {
            Some(top_bar_tab) => self.show_environment_tools(top_bar_tab, None, None, tx),
            None => {
                self.environment_ui.tools_open = true;
                self.environment_ui.active_tab = EnvironmentTab::NewTab;
                if self.environment_ui.open_tabs.is_empty() {
                    self.environment_ui.open_tabs.push(EnvironmentTab::NewTab);
                }
                self.environment_ui.front_surface = FrontSurface::Tools;
                self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
                self.persist_environment_state();
            }
        }
    }

    /// Opens and selects the Environment panel's Terminal tab (used when docking terminal to side).
    pub fn open_environment_terminal_tab(&mut self, _tx: &mut Tx) {
        self.environment_ui.tools_open = true;
        self.environment_ui.open_tabs.retain(|t| *t != EnvironmentTab::NewTab);
        if !self.environment_ui.open_tabs.contains(&EnvironmentTab::Terminal) {
            self.environment_ui.open_tabs.push(EnvironmentTab::Terminal);
        }
        self.environment_ui.active_tab = EnvironmentTab::Terminal;
        self.environment_ui.front_surface = FrontSurface::Tools;
        self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
        self.persist_environment_state();
    }

    /// Closes the Environment panel's Terminal tab (used when undocking terminal back to bottom or hiding).
    pub fn close_environment_terminal_tab(&mut self, _tx: &mut Tx) {
        if self.environment_ui.open_tabs.contains(&EnvironmentTab::Terminal) {
            self.close_environment_tab(EnvironmentTab::Terminal);
        }
    }

    /// True when the Environment panel is open and showing the docked Terminal tab.
    pub fn is_environment_terminal_tab_showing(&self) -> bool {
        self.environment_ui.tools_open && self.environment_ui.active_tab == EnvironmentTab::Terminal
    }

    /// Closes one tool tab; closing the last real tab returns to `NewTab`.
    pub fn close_environment_tab(&mut self, tab: EnvironmentTab) {
        if self.environment_ui.git_busy {
            return;
        }
        self.environment_ui.open_tabs.retain(|t| *t != tab);
        if self.environment_ui.open_tabs.is_empty() {
            self.environment_ui.open_tabs.push(EnvironmentTab::NewTab);
            self.environment_ui.active_tab = EnvironmentTab::NewTab;
        } else if self.environment_ui.active_tab == tab {
            self.environment_ui.active_tab = *self.environment_ui.open_tabs.last().unwrap_or(&EnvironmentTab::NewTab);
        }
        self.persist_environment_state();
    }

    /// Adjusts the Environment panel width by `delta` pixels (clamped to resize bounds) and persists it.
    pub fn resize_environment_by(&mut self, delta: f32) {
        let layout = resolve_panel_layout(self.environment_ui.width, self.viewport().0);
        let next = (layout.width + delta).clamp(layout.min, layout.max);
        self.environment_ui.width = next;
        self.persist_environment_state();
    }

    pub fn close_environment_panel(&mut self, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        self.environment_ui.tools_open = false;
        self.shell.docked_right_panel = false;
        if self.environment_ui.quick_view_open {
            self.environment_ui.front_surface = FrontSurface::QuickView;
        }
        self.persist_environment_state();
        let opener = self.environment_ui.tools_opener.take();
        let target = match opener.as_deref() {
            Some(ENVIRONMENT_TOGGLE_KEY) if self.environment_ui.hide_environment_toggle => "app".to_owned(),
            Some(key) => key.to_owned(),
            None => "app".to_owned(),
        };
        tx.focus(target, true);
    }

    /// Refreshes the Files panel directory listing and reloads the open (or failed-to-open) file
    /// from disk when not dirty so agent `write_file`/`edit_file` calls appear live.
    pub fn refresh_workspace_files(&mut self) {
        let Some(folder) = self.active_environment_folder() else {
            self.environment_ui.files_list.clear();
            return;
        };
        let folder_changed = self.environment_ui.files_workspace_folder.as_deref() != Some(folder.as_path());
        self.environment_ui.files_workspace_folder = Some(folder.clone());
        self.environment_ui.files_list = list_workspace_files(&folder);
        if folder_changed {
            self.environment_ui.open_file = None;
            self.environment_ui.file_load_error = None;
            self.environment_ui.file_dirty = false;
            self.environment_ui.file_saved_notice = false;
            self.environment_ui.unsaved_nav_warning = false;
            self.update_file_nav_blocker(false);
            return;
        }
        if !self.environment_ui.file_dirty
            && let Some(selected) = self.environment_ui.open_file.clone()
        {
            let full = folder.join(&selected);
            if let Ok(content) = std::fs::read_to_string(&full)
                && (self.environment_ui.file_load_error.is_some() || self.environment_ui.file_editor.text != content)
            {
                self.environment_ui.file_saved_content = content.clone();
                self.environment_ui.file_editor = TextEdit::new(&content);
                self.environment_ui.file_load_error = None;
            }
        }
    }

    pub fn open_workspace_file(&mut self, name: &str, tx: &mut Tx) {
        let Some(folder) = self.active_environment_folder() else {
            return;
        };
        self.environment_ui.files_workspace_folder = Some(folder.clone());
        self.environment_ui.open_file = Some(name.to_owned());
        self.environment_ui.file_dirty = false;
        self.environment_ui.file_saved_notice = false;
        self.environment_ui.unsaved_nav_warning = false;
        self.update_file_nav_blocker(false);
        let path = folder.join(name);
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                self.environment_ui.file_saved_content = content.clone();
                self.environment_ui.file_editor = TextEdit::new(&content);
                self.environment_ui.file_load_error = None;
                tx.focus(FILE_EDITOR_KEY, false);
            }
            Err(err) => {
                self.environment_ui.file_load_error = Some(err.to_string());
            }
        }
    }

    pub fn save_open_workspace_file(&mut self) {
        let Some(name) = self.environment_ui.open_file.clone() else { return };
        let Some(folder) = self.active_environment_folder() else {
            return;
        };
        let content = self.environment_ui.file_editor.text.clone();
        if std::fs::write(folder.join(&name), &content).is_ok() {
            self.environment_ui.file_saved_content = content;
            self.environment_ui.file_load_error = None;
            self.environment_ui.file_dirty = false;
            self.environment_ui.file_saved_notice = true;
            self.environment_ui.unsaved_nav_warning = false;
            self.update_file_nav_blocker(false);
        }
    }

    pub fn update_file_nav_blocker(&mut self, dirty: bool) {
        self.environment_ui.dirty_flag.store(dirty, Ordering::SeqCst);
        if dirty && self.environment_ui.nav_blocker_id.is_none() {
            let flag = Arc::clone(&self.environment_ui.dirty_flag);
            let id = self.add_navigation_blocker(Box::new(move |_| {
                if flag.load(Ordering::SeqCst) {
                    aiden_shell_core::history::BlockerDecision::Block
                } else {
                    aiden_shell_core::history::BlockerDecision::Allow
                }
            }));
            self.environment_ui.nav_blocker_id = Some(id);
        } else if !dirty && let Some(id) = self.environment_ui.nav_blocker_id.take() {
            self.remove_navigation_blocker(id);
        }
    }

    /// Checks out `branch` in the active workspace's Git repo (or holds in `git_busy` when
    /// `hold_next_checkout` is enabled for testing).
    pub fn checkout_branch(&mut self, branch: &str) {
        if self.environment_ui.hold_next_checkout {
            self.environment_ui.git_busy = true;
            self.environment_ui.held_checkout_branch = Some(branch.to_owned());
            return;
        }
        let Some(folder) = self.active_environment_folder() else {
            return;
        };
        let _ = run_git(&folder, &["checkout", branch]);
        self.environment_ui.branch_picker_open = false;
        self.refresh_workspace_git_probe();
        self.sync();
    }

    /// Releases a test-held `git:checkout` operation.
    pub fn finish_held_git_checkout(&mut self) {
        self.environment_ui.git_busy = false;
        self.environment_ui.hold_next_checkout = false;
        if let Some(branch) = self.environment_ui.held_checkout_branch.take()
            && let Some(folder) = self.active_environment_folder()
        {
            let _ = run_git(&folder, &["checkout", &branch]);
        }
        self.refresh_workspace_git_probe();
        self.sync();
    }

    /// Creates and checks out a new Git branch `name` in the active workspace's repository.
    pub fn create_and_checkout_branch(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let Some(folder) = self.active_environment_folder() else {
            return;
        };
        if run_git(&folder, &["checkout", "-b", trimmed]).is_some() {
            self.environment_ui.create_branch_open = false;
            self.environment_ui.branch_picker_open = false;
            self.environment_ui.branch_search = TextEdit::new("");
            self.environment_ui.new_branch_name = TextEdit::new("");
            self.refresh_workspace_git_probe();
            self.sync();
        }
    }

    /// Syncs `ShellUi::docked_right_panel` and `TopBarData` Git/access info.
    pub fn sync_environment_ui(&mut self) {
        let cw = self.environment_container_width();
        self.shell.docked_right_panel = self.environment_ui.is_docked(cw);
        if let Some(ws) = self.top_bar_workspace_entry().cloned() {
            let access = self.workspace_permission_for(&ws.id) != "none";
            if access
                && ws.folder_path.is_some()
                && !ws.no_workspace
                && self.environment_ui.git_probe.folder.as_deref() != ws.folder_path.as_deref()
            {
                self.refresh_workspace_git_probe();
            }
            let git_info = (access && ws.folder_path.is_some() && !ws.no_workspace)
                .then(|| self.environment_ui.git_probe.to_git_info());
            if let Some(chip) = &mut self.top.workspace {
                chip.access = access;
                chip.git = git_info;
            }
        }
    }
}

/// Handles Escape at the window level for branch picker, Environment tools, and Quick View.
pub fn handle_escape(s: &mut App, tx: &mut Tx) -> bool {
    if s.environment_ui.branch_picker_open {
        s.environment_ui.branch_picker_open = false;
        s.environment_ui.create_branch_open = false;
        return true;
    }
    let cw = s.environment_container_width();
    if s.environment_ui.tools_presented(cw) {
        if !s.environment_ui.git_busy {
            s.close_environment_panel(tx);
        }
        return true;
    }
    if s.environment_ui.quick_view_visible(cw) {
        if !s.environment_ui.git_busy {
            s.close_quick_view(tx);
        }
        return true;
    }
    false
}

/// Renders the inline (docked) Environment panel when the window is wide enough for side-by-side.
pub fn inline_tools_surface(s: &App, cw: f32) -> El {
    tools_surface(s, cw, true)
}

/// Renders floating Environment / Quick View / branch picker / workspace settings overlays and the
/// surface-mode marker (when on a chat/home route).
pub fn environment_surfaces(s: &App, cx: &rune::Cx<App>) -> Vec<El> {
    if !matches!(s.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. }) {
        return Vec::new();
    }
    let cw = s.environment_container_width();
    let mode = s.environment_ui.surface_mode(cw);
    let mut out = vec![el().key(ENVIRONMENT_SURFACE_MODE_KEY).description(mode.as_str()).w(0.0).h(0.0)];
    if s.environment_ui.tools_open && !s.environment_ui.is_docked(cw) {
        out.push(tools_surface(s, cw, false));
    }
    if s.environment_ui.quick_view_visible(cw) {
        out.push(quick_view_surface(s, cx, cw));
    }
    if s.environment_ui.branch_picker_open {
        out.push(branch_picker_popover(s));
    }
    if s.environment_ui.workspace_settings_open {
        out.push(workspace_settings_dialog(s));
    }
    out
}

fn launcher_view(p: &Pal, t: &Type, reduced: bool) -> El {
    let tool_btn = |key: &'static str, name: &'static str, glyph: &'static rune::Icon, tab: EnvironmentTab| {
        Button::new(key, name)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .reduced(reduced)
            .on_press(move |s: &mut App, tx| s.open_environment_tab(tab, tx))
            .build(p, t)
    };
    col()
        .key("environment-new-tab-panel")
        .role("tabpanel")
        .label("New tab")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .gap(12.0)
        .child(text("Open a tool").font(t.small_strong).color(p.text2))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(tool_btn("env-launch-files", "Files", &lucide::FOLDER, EnvironmentTab::Files))
                .child(tool_btn("env-launch-context", "Context", &lucide::APP_WINDOW, EnvironmentTab::Context))
                .child(tool_btn("env-launch-terminal", "Terminal", &lucide::TERMINAL, EnvironmentTab::Terminal)),
        )
}

fn tools_surface(s: &App, vw: f32, docked: bool) -> El {
    let (p, t, m) = kit(s);
    let layout = resolve_panel_layout(s.environment_ui.width, vw);
    let inert = s.environment_ui.tools_inert(vw);
    let active = s.environment_ui.active_tab;
    let right_pad = if docked {
        12.0 + aiden_shell::look::window_controls_inset(s.window_chrome, s.shell_cores.window.full_screen)
    } else {
        12.0
    };

    let resize_handle = el()
        .key(ENVIRONMENT_RESIZE_KEY)
        .role("separator")
        .label("Resize environment panel")
        .orientation(Orientation::Vertical)
        .range_value(f64::from(layout.width.round()), f64::from(layout.min.round()), f64::from(layout.max.round()))
        .focusable(true)
        .w(6.0)
        .h_full()
        .fill(rune::Color::TRANSPARENT)
        .on_key(|s: &mut App, ev, _| match ev.key {
            Key::Right => {
                s.resize_environment_by(-RESIZE_STEP);
                true
            }
            Key::Left => {
                s.resize_environment_by(RESIZE_STEP);
                true
            }
            _ => false,
        });

    let mut tablist = row()
        .key("environment-views-tablist")
        .role("tablist")
        .label("Environment views")
        .items_center()
        .gap(4.0)
        .grow(1.0)
        .min_w(0.0);

    for &tab in &s.environment_ui.open_tabs {
        let selected = active == tab;
        let mut tab_item = row()
            .key(format!("env-tab-wrap-{}", tab.id()))
            .items_center()
            .gap(2.0)
            .radius(RADII.control)
            .fill(if selected { p.list_hover } else { rune::Color::TRANSPARENT })
            .px(6.0)
            .h(26.0)
            .child(
                el().key(tab.tab_key())
                    .role("tab")
                    .label(tab.label())
                    .focus_selected(selected)
                    .focusable(true)
                    .on_press_tx(move |s: &mut App, tx| s.open_environment_tab(tab, tx))
                    .child(text(tab.label()).font(t.small).color(p.text)),
            );
        if tab != EnvironmentTab::NewTab {
            tab_item = tab_item.child(
                Button::new(format!("env-close-{}", tab.id()), format!("Close {} tab", tab.label()))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::X)
                    .icon_only()
                    .reduced(m.reduced)
                    .on_press(move |s: &mut App, _| s.close_environment_tab(tab))
                    .build(&p, &t),
            );
        }
        tablist = tablist.child(tab_item);
    }

    let new_tab_btn = Button::<App>::new("env-new-tab-btn", "New workspace tab")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .icon_only()
        .reduced(m.reduced)
        .on_press(|s: &mut App, tx| s.open_environment_tab(EnvironmentTab::NewTab, tx))
        .build(&p, &t);

    let close_btn = Button::<App>::new(CLOSE_ENV_KEY, "Close environment panel")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::X)
        .icon_only()
        .reduced(m.reduced)
        .on_press(|s: &mut App, tx| s.close_environment_panel(tx))
        .build(&p, &t);

    let header = row()
        .key(TOOLS_HEADER_KEY)
        .w_full()
        .h(HEADER_BAND)
        .items_center()
        .justify_between()
        .gap(4.0)
        .pl(12.0)
        .pr(right_pad)
        .child(tablist)
        .child(new_tab_btn)
        .child(close_btn);

    let body = match active {
        EnvironmentTab::NewTab => launcher_view(&p, &t, m.reduced),
        EnvironmentTab::Files => files_tab_body(s),
        EnvironmentTab::Review => review_tab_body(s),
        EnvironmentTab::Browser => col()
            .key("environment-browser-panel")
            .role("tabpanel")
            .label("Browser")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(12.0)
            .child(text("Browser").font(t.small).color(p.text2)),
        EnvironmentTab::Context => context_tab_body(s, &p, &t),
        EnvironmentTab::Terminal => col()
            .key("environment-terminal-panel")
            .role("tabpanel")
            .label("Terminal")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .children(crate::terminal::side_drawer(s).into_iter().collect::<Vec<_>>()),
    };

    let content = col()
        .key("environment-panel-content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(if docked { p.window_base } else { p.popover })
        .child(header)
        .child(el().h(1.0).w_full().fill(p.separator))
        .child(body.grow(1.0).min_h(0.0));

    let mut panel = row()
        .key(TOOLS_SURFACE_KEY)
        .role("complementary")
        .label("Environment work surface")
        .w(layout.width)
        .on_key(|s: &mut App, ev, tx| {
            if ev.key == Key::Escape {
                s.close_environment_panel(tx);
                return true;
            }
            false
        })
        .child(resize_handle)
        .child(el().w(1.0).h_full().fill(p.separator))
        .child(content);

    if docked {
        panel = panel.h_full();
    } else {
        panel = panel.pin(None, Some(HEADER_BAND), Some(0.0), Some(0.0)).paint_order(55);
    }
    if inert {
        panel = panel.inert();
    }
    panel
}

fn files_tab_body(s: &App) -> El {
    let (p, t, m) = kit(s);
    let refresh = Button::<App>::new(FILE_REFRESH_KEY, "Refresh files")
        .variant(Variant::Bar)
        .size(Size::Small)
        .reduced(m.reduced)
        .on_press(|s: &mut App, _| s.refresh_workspace_files())
        .build(&p, &t);

    let mut tree = col()
        .key("environment-files-tree")
        .role("region")
        .label("Workspace files")
        .w(180.0)
        .min_w(0.0)
        .h_full()
        .padding(8.0)
        .gap(4.0)
        .child(refresh);

    for name in &s.environment_ui.files_list {
        let fname = name.clone();
        let active = s.environment_ui.open_file.as_deref() == Some(name.as_str());
        tree = tree.child(
            el().key(format!("file-row-{name}"))
                .role("button")
                .label(name.clone())
                .focusable(true)
                .w_full()
                .px(8.0)
                .py(4.0)
                .radius(RADII.control)
                .fill(if active { p.list_hover } else { rune::Color::TRANSPARENT })
                .on_press_tx(move |s: &mut App, tx| s.open_workspace_file(&fname, tx))
                .child(text(name.clone()).font(t.small).color(p.text).truncate()),
        );
    }

    let mut editor_pane =
        col().key("environment-files-editor-pane").grow(1.0).min_w(0.0).h_full().padding(12.0).gap(8.0);
    if let Some(open_name) = &s.environment_ui.open_file {
        if s.environment_ui.file_load_error.is_some() {
            let retry_name = open_name.clone();
            editor_pane =
                editor_pane.child(text(format!("Could not open {open_name}.")).font(t.small).color(p.text2)).child(
                    Button::<App>::new("env-file-retry", "Try again")
                        .size(Size::Small)
                        .reduced(m.reduced)
                        .on_press(move |s: &mut App, tx| s.open_workspace_file(&retry_name, tx))
                        .build(&p, &t),
                );
        } else {
            let editor = text_input(&s.environment_ui.file_editor, t.code)
                .key(FILE_EDITOR_KEY)
                .role("textbox")
                .label(format!("Edit {open_name}"))
                .w_full()
                .grow(1.0)
                .min_h(120.0)
                .color(p.text)
                .padding(8.0)
                .radius(RADII.control)
                .fill(p.control)
                .on_edit(|s: &mut App| &mut s.environment_ui.file_editor);
            let save = Button::<App>::new(FILE_SAVE_KEY, "Save")
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(|s: &mut App, _| s.save_open_workspace_file())
                .build(&p, &t);
            editor_pane = editor_pane.child(editor).child(row().items_center().gap(8.0).child(save));
            if s.environment_ui.file_saved_notice {
                editor_pane = editor_pane.child(text("Saved").font(t.small).color(p.text2));
            }
            if s.environment_ui.unsaved_nav_warning {
                editor_pane =
                    editor_pane.child(text("Save or discard the open file's edits first").font(t.small).color(p.text));
            }
        }
    } else {
        editor_pane = editor_pane.child(text("Select a file to view or edit.").font(t.small).color(p.text2));
    }

    row()
        .key("environment-files-panel")
        .role("tabpanel")
        .label("Files")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(tree)
        .child(el().w(1.0).h_full().fill(p.separator))
        .child(editor_pane)
}

fn context_tab_body(s: &App, p: &Pal, t: &Type) -> El {
    let pressure = s.composer_snap.context.clone().or_else(|| s.project_context_for_inspector());
    let details = pressure.map(|pressure| {
        let sel = &s.providers.selection;
        let provider_id = (!sel.provider_id.is_empty()).then(|| sel.provider_id.clone());
        let model_id = (!sel.model.is_empty()).then(|| sel.model.clone());
        aiden_feature_composer::ChatContextDetails {
            chat_title: s.top.title.clone(),
            created_at: 0.0,
            updated_at: 0.0,
            messages: s.transcript.messages.clone(),
            provider_id,
            provider_label: sel.provider_id.clone(),
            model_id,
            model_label: sel.model.clone(),
            pressure: Some(pressure.clone()),
            compacting: s.composer_snap.compacting,
        }
    });
    col()
        .key("environment-context-panel")
        .role("tabpanel")
        .label("Context")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .child(aiden_feature_composer::chat_context_panel(details.as_ref(), p, t))
}

fn review_tab_body(s: &App) -> El {
    let (p, t, _) = kit(s);
    let sub = s.environment_ui.review_subtab;
    let changes = Button::<App>::new("review-subtab-changes", "Changes")
        .variant(Variant::Bar)
        .size(Size::Small)
        .on_press(|s: &mut App, _| s.environment_ui.review_subtab = ReviewSubtab::Changes)
        .build(&p, &t)
        .role("tab")
        .focus_selected(sub == ReviewSubtab::Changes);
    let compare = Button::<App>::new("review-subtab-compare", "Compare")
        .variant(Variant::Bar)
        .size(Size::Small)
        .on_press(|s: &mut App, _| s.environment_ui.review_subtab = ReviewSubtab::Compare)
        .build(&p, &t)
        .role("tab")
        .focus_selected(sub == ReviewSubtab::Compare);
    col()
        .key("environment-review-panel")
        .role("tabpanel")
        .label("Changes")
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .child(row().role("tablist").label("Review mode").gap(4.0).child(changes).child(compare))
}

fn quick_view_surface(s: &App, cx: &rune::Cx<App>, vw: f32) -> El {
    let docked_tools = s.environment_ui.is_docked(vw);
    let layout = resolve_panel_layout(s.environment_ui.width, vw);
    let right_offset = if docked_tools { layout.width + SURFACE_GAP } else { SURFACE_GAP };
    // `resolveQuickViewLayout`: QUICK_VIEW_WIDTH (380), never wider than the window less 24.
    let width = QUICK_VIEW_WIDTH.min((vw - 24.0).max(0.0));
    let mut panel = col()
        .key(QUICK_VIEW_SURFACE_KEY)
        .role("complementary")
        .label("Quick View")
        .pin(None, Some(HEADER_BAND + 8.0), Some(right_offset), None)
        .w(width)
        .gap(8.0)
        .paint_order(60)
        .on_key(|s: &mut App, ev, tx| {
            if ev.key == Key::Escape {
                if s.environment_ui.branch_picker_open {
                    s.environment_ui.branch_picker_open = false;
                    s.environment_ui.create_branch_open = false;
                    return true;
                }
                s.close_quick_view(tx);
                return true;
            }
            false
        });
    if let Some(cards) = crate::quick_view::cards(s, cx) {
        panel = panel.child(cards);
    }
    panel
}

fn branch_picker_popover(s: &App) -> El {
    let (p, t, _) = kit(s);
    let query = s.environment_ui.branch_search.text.trim().to_owned();
    let branches = &s.environment_ui.git_probe.branches;
    let matching: Vec<String> = branches
        .iter()
        .filter(|b| query.is_empty() || b.to_lowercase().contains(&query.to_lowercase()))
        .cloned()
        .collect();
    let exact_exists = branches.iter().any(|b| b == &query);
    let show_create = !query.is_empty() && !exact_exists;

    let cw = s.environment_container_width();
    let right_offset = if s.environment_ui.is_docked(cw) {
        resolve_panel_layout(s.environment_ui.width, cw).width + SURFACE_GAP + 16.0
    } else {
        16.0
    };
    let mut content = col()
        .key("branch-picker-popover")
        .role("dialog")
        .label("Switch branch")
        .pin(None, Some(HEADER_BAND + 64.0), Some(right_offset), None)
        .w(280.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(8.0)
        .gap(6.0)
        .paint_order(70)
        .on_key(|s: &mut App, ev, _| {
            if ev.key == Key::Escape {
                s.environment_ui.branch_picker_open = false;
                s.environment_ui.create_branch_open = false;
                return true;
            }
            false
        });

    if s.environment_ui.create_branch_open {
        let name_input = text_input(&s.environment_ui.new_branch_name, t.regular)
            .key(NEW_BRANCH_NAME_KEY)
            .role("textbox")
            .label("New branch name")
            .single_line()
            .color(p.text)
            .padding(8.0)
            .radius(RADII.control)
            .fill(p.control)
            .on_edit(|s: &mut App| &mut s.environment_ui.new_branch_name)
            .on_submit(|s: &mut App, _| {
                let name = s.environment_ui.new_branch_name.text.clone();
                s.create_and_checkout_branch(&name);
            })
            .autofocus();
        content = content.child(name_input);
    } else {
        let search_query = query.clone();
        let search = text_input(&s.environment_ui.branch_search, t.regular)
            .key(BRANCH_SEARCH_KEY)
            .placeholder("Search branches", p.text3)
            .single_line()
            .color(p.text)
            .padding(8.0)
            .radius(RADII.control)
            .fill(p.control)
            .on_edit(|s: &mut App| &mut s.environment_ui.branch_search)
            .on_submit(move |s: &mut App, tx| {
                if show_create {
                    s.environment_ui.create_branch_open = true;
                    s.environment_ui.new_branch_name = TextEdit::new(&search_query);
                    tx.focus(NEW_BRANCH_NAME_KEY, false);
                }
            })
            .autofocus();
        let mut list = col().role("listbox").label("Branches").gap(2.0);
        for b in matching {
            let branch = b.clone();
            list = list.child(
                row()
                    .key(format!("branch-option-{b}"))
                    .role("option")
                    .label(b.clone())
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .hover_fill(p.control)
                    .on_press(move |s: &mut App| s.checkout_branch(&branch))
                    .child(text(b).font(t.small).color(p.text)),
            );
        }
        if show_create {
            let label = format!("Create branch \u{201c}{query}\u{201d}\u{2026}");
            let q = query.clone();
            list = list.child(
                row()
                    .key("branch-option-create")
                    .role("option")
                    .label(label.clone())
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .fill(p.list_selection)
                    .on_press_tx(move |s: &mut App, tx| {
                        s.environment_ui.create_branch_open = true;
                        s.environment_ui.new_branch_name = TextEdit::new(&q);
                        tx.focus(NEW_BRANCH_NAME_KEY, false);
                    })
                    .child(text(label).font(t.small).color(p.text)),
            );
        }
        content = content.child(search).child(list);
    }
    content
}

impl aiden_feature_settings::approvals::WorkspaceApprovalHost for App {
    fn workspace_value(&self) -> aiden_json::Value {
        let Some(id) = self.workspace_settings_target_id() else {
            return aiden_json::Value::Null;
        };
        crate::workspace_folder::workspace_record_value(self, &id).unwrap_or(aiden_json::Value::Null)
    }

    fn global_settings_value(&self) -> Option<aiden_json::Value> {
        Some(aiden_json::json!({
            "approvalMode": self.settings.as_ref().and_then(|s| s.approval_mode.clone()),
            "approvalModeOrigin": self.settings.as_ref().and_then(|s| s.approval_mode_origin.clone()),
        }))
    }

    fn usable_model(&self) -> bool {
        !self.providers.selection.model.is_empty()
    }

    /// `workspacesApi.update`'s approval fields: the workspace keeps following Settings until the
    /// person chooses a mode, and a revoked Mac grant is dropped from its stored set. The change
    /// applies to the record as stored inside the store's transaction
    /// (`applyWorkspaceApprovalChange`), so a grant saved meanwhile is never written over, and a
    /// mode or grant set going back to "follow Settings"/"none" deletes its key as TS does.
    fn patch_workspace(&mut self, patch: aiden_json::Value) {
        let Some(id) = self.workspace_settings_target_id() else { return };
        let change = match aiden_approvals::approval_mode::parse_workspace_approval_change(&patch) {
            Ok(Some(change)) => change,
            Ok(None) => return,
            Err(err) => {
                self.toast_error_now("This workspace's approvals could not be saved.", Some(&err));
                return;
            }
        };
        let updated_at = self.now() as f64;
        let saved = self.services.stores.local.mutate(move |config| {
            let Some(list) = config.get("workspaces").and_then(aiden_json::Value::as_array).cloned() else {
                return Err(aiden_fs::StoreError::other("This workspace's approvals could not be saved."));
            };
            let mut next = Vec::with_capacity(list.len());
            let mut found = false;
            for workspace in list {
                let Some(mut record) = workspace.as_object().cloned() else {
                    next.push(workspace);
                    continue;
                };
                if record.get("id").and_then(aiden_json::Value::as_str) != Some(id.as_str()) {
                    next.push(aiden_json::Value::Object(record));
                    continue;
                }
                found = true;
                let current = aiden_json::Value::Object(record.clone());
                let applied = aiden_approvals::approval_mode::workspace_approval_patch(&current, change);
                record.insert("updatedAt".to_owned(), aiden_json::Value::Number(updated_at));
                if let Some(permission) = applied.permission {
                    record.insert("permission".to_owned(), aiden_json::Value::from(permission));
                }
                match applied.approval_mode {
                    Some(mode) => {
                        record.insert("approvalMode".to_owned(), aiden_json::Value::from(mode.as_str()));
                    }
                    None => {
                        record.remove("approvalMode");
                    }
                }
                match &applied.mac_grants {
                    Some(grants) => {
                        record.insert("macGrants".to_owned(), aiden_approvals::approval_mode::mac_grants_value(grants));
                    }
                    None => {
                        record.remove("macGrants");
                    }
                }
                next.push(aiden_json::Value::Object(record));
            }
            if !found {
                return Err(aiden_fs::StoreError::other("This workspace's approvals could not be saved."));
            }
            if let Some(object) = config.as_object_mut() {
                object.insert("workspaces".to_owned(), aiden_json::Value::Array(next));
            }
            Ok(())
        });
        if let Err(err) = saved {
            self.toast_error_now("This workspace's approvals could not be saved.", Some(&err.to_string()));
        }
        self.reload_workspaces();
        self.sync();
    }

    fn approvals_choice_open(&self) -> bool {
        self.environment_ui.workspace_settings_approvals_open
    }

    fn set_approvals_choice_open(&mut self, open: bool) {
        self.environment_ui.workspace_settings_approvals_open = open;
    }
}

impl App {
    /// Target workspace id for the open Workspace settings dialog, falling back to the top bar workspace.
    pub fn workspace_settings_target_id(&self) -> Option<String> {
        self.environment_ui
            .workspace_settings_workspace_id
            .clone()
            .or_else(|| self.top_bar_workspace_entry().map(|w| w.id.clone()))
    }

    /// Whether `workspace_id` has its own Workspace settings dialog (`workspaceHasOwnSettings`).
    pub fn workspace_has_own_settings_id(&self, workspace_id: &str) -> bool {
        self.workspaces.iter().find(|w| w.id == workspace_id).is_some_and(|w| {
            aiden_feature_settings::workspace_settings::workspace_has_own_settings(
                w.folder_path.as_deref(),
                w.no_workspace,
            )
        })
    }

    /// Opens the Workspace settings dialog for `workspace_id` if it has its own settings.
    pub fn open_workspace_settings_for(&mut self, workspace_id: &str, opener: Option<&str>) {
        let Some(ws) = self.workspaces.iter().find(|w| w.id == workspace_id).cloned() else {
            return;
        };
        if !aiden_feature_settings::workspace_settings::workspace_has_own_settings(
            ws.folder_path.as_deref(),
            ws.no_workspace,
        ) {
            return;
        }
        self.environment_ui.workspace_settings_open = true;
        self.environment_ui.workspace_settings_workspace_id = Some(ws.id);
        self.environment_ui.workspace_settings_access_open = false;
        self.environment_ui.workspace_settings_approvals_open = false;
        self.environment_ui
            .workspace_settings_ui
            .reset_for(&ws.name, aiden_feature_settings::workspace_settings::WorkspaceSettingsTab::General);
        self.environment_ui.workspace_settings_dialog = DialogState::new();
        self.environment_ui.workspace_settings_dialog.open(&mut self.shell.layers, opener);
    }

    /// Closes the Workspace settings dialog.
    pub fn close_workspace_settings(&mut self) {
        self.environment_ui.workspace_settings_open = false;
        self.environment_ui.workspace_settings_access_open = false;
        self.environment_ui.workspace_settings_approvals_open = false;
        self.environment_ui.workspace_settings_ui.access_open = false;
        self.environment_ui.workspace_settings_ui.skills_more_open = false;
        self.environment_ui.workspace_settings_ui.connectors_more_open = false;
        self.environment_ui.workspace_settings_dialog.close(&mut self.shell.layers);
    }

    /// `workspacesApi.update(id, { [key]: value })` from the Workspace settings dialog: merges one
    /// field into the stored record and saves it through `saveWorkspace`, which stamps
    /// `updatedAt` and normalizes the off-lists (`workspaceCapabilityFields`: trimmed, deduped,
    /// sorted, dropped for a No workspace chat). `None` removes the key. A failed save shows
    /// `failure` as TS's `toast.error`. Returns the saved workspace id.
    fn save_workspace_field(&mut self, key: &str, value: Option<Value>, failure: &str) -> Option<String> {
        let ws_id = self.workspace_settings_target_id()?;
        let saved = match self.services.stores.get_workspace(&ws_id) {
            Ok(Some(existing)) => {
                let mut next = existing.as_object().cloned().unwrap_or_default();
                match value {
                    Some(value) => {
                        next.insert(key, value);
                    }
                    None => {
                        next.remove(key);
                    }
                }
                self.services.stores.save_workspace(&Value::Object(next), None).map(drop).map_err(|e| e.to_string())
            }
            Ok(None) => Err(format!("Workspace {ws_id} not found.")),
            Err(err) => Err(err.to_string()),
        };
        self.reload_workspaces();
        self.sync();
        match saved {
            Ok(()) => Some(ws_id),
            Err(err) => {
                self.toast_error_now(failure, Some(&err));
                None
            }
        }
    }
}

fn workspace_settings_dialog(s: &App) -> El {
    let (p, t, m) = kit(s);
    let ws_id = s.workspace_settings_target_id().unwrap_or_default();
    let ws = s.workspaces.iter().find(|w| w.id == ws_id).cloned();
    let description = ws.as_ref().map(|w| match w.folder_path.as_deref().filter(|f| !f.is_empty()) {
        Some(folder) => format!("{} \u{00b7} {folder}", w.name),
        None => w.name.clone(),
    });
    let look = aiden_feature_settings::SettingsHost::settings_look(s);
    let approval_fields =
        (!ws_id.is_empty()).then(|| aiden_feature_settings::approvals::workspace_approval_fields::<App>(s, &look));
    let body =
        aiden_feature_settings::workspace_settings::workspace_settings_dialog_body::<App>(s, approval_fields, &look);
    let footer = row().w_full().justify_end().child(
        Button::<App>::new(WS_SETTINGS_DONE_KEY, "Done")
            .size(Size::Small)
            .on_press(|s: &mut App, _| s.close_workspace_settings())
            .build(&p, &t),
    );
    dialog(
        DialogFrame {
            key: WS_SETTINGS_DIALOG_KEY,
            title: "Workspace settings",
            description: description.as_deref(),
            size: DialogSize::Wide,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &s.environment_ui.workspace_settings_dialog,
        body,
        Some(footer),
        |s: &mut App, _| s.close_workspace_settings(),
        &m,
        &p,
        &t,
    )
}

impl aiden_feature_settings::workspace_settings::WorkspaceMemoryHost for App {
    fn global_memory_enabled(&self) -> bool {
        self.settings.as_ref().and_then(|s| s.extra.get("memoryEnabled")).and_then(Value::as_bool) != Some(false)
    }
    fn workspace_memory_enabled(&self) -> bool {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return true;
        };
        self.services
            .stores
            .get_workspace(&ws_id)
            .ok()
            .flatten()
            .and_then(|v| v.get("memoryEnabled").and_then(Value::as_bool))
            != Some(false)
    }
    fn set_workspace_memory_enabled(&mut self, enabled: bool) {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return;
        };
        drop(aiden_feature_settings::SettingsHost::set_workspace_memory_enabled(self, &ws_id, enabled));
    }
    fn open_memory_settings(&mut self, _tx: &mut Tx) {
        self.close_workspace_settings();
        self.settings_ui.section = aiden_settings_core::SettingsSection::Memory;
        App::navigate(self, aiden_shell_core::route::Route::Settings { section: Some("memory".to_owned()) });
    }
}

impl aiden_feature_settings::workspace_settings::WorkspaceSettingsHost for App {
    fn ws_ui(&self) -> &aiden_feature_settings::workspace_settings::WorkspaceSettingsUi {
        &self.environment_ui.workspace_settings_ui
    }
    fn ws_ui_mut(&mut self) -> &mut aiden_feature_settings::workspace_settings::WorkspaceSettingsUi {
        &mut self.environment_ui.workspace_settings_ui
    }
    fn ws_name(&self) -> String {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return String::new();
        };
        self.workspaces.iter().find(|w| w.id == ws_id).map(|w| w.name.clone()).unwrap_or_default()
    }
    fn ws_folder_path(&self) -> Option<String> {
        let ws_id = self.workspace_settings_target_id()?;
        self.workspaces.iter().find(|w| w.id == ws_id).and_then(|w| w.folder_path.clone())
    }
    fn ws_is_macos(&self) -> bool {
        self.env.platform == aiden_core::Platform::MacOs
    }
    fn ws_permission(&self) -> String {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return "ask".to_owned();
        };
        self.workspace_permission_for(&ws_id)
    }
    fn ws_set_name(&mut self, name: String) {
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        self.save_workspace_field("name", Some(Value::from(trimmed.as_str())), "Couldn't rename this workspace.");
    }
    fn ws_open_folder(&mut self) {
        if let Some(folder) = self.ws_folder_path()
            && let Err(err) = self.env.opener.open(aiden_core::OpenRequest::Reveal(PathBuf::from(folder)))
        {
            self.toast_error_now("Couldn't open this folder.", Some(&err));
        }
    }
    fn ws_set_permission(&mut self, permission: &str) {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return;
        };
        self.set_workspace_permission(&ws_id, permission);
        if let Some(skills) = &self.services.skills {
            skills.invalidate(Some(&ws_id));
        }
    }
    fn ws_skills_enabled_globally(&self) -> bool {
        let doc = self.services.stores.settings.load().ok();
        aiden_skills::skills_enabled_from_settings(doc.as_ref())
    }
    fn ws_skill_choices(&self) -> Vec<aiden_feature_settings::workspace_settings::WorkspaceSkillChoice> {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return Vec::new();
        };
        let Some(skills) = &self.services.skills else {
            return Vec::new();
        };
        let Some(snapshot) = skills.snapshot(&ws_id) else {
            return Vec::new();
        };
        aiden_skills::workspace_skill_choices(&snapshot)
            .into_iter()
            .map(|c| aiden_feature_settings::workspace_settings::WorkspaceSkillChoice {
                key: c.key,
                name: c.name,
                description: c.description,
                source: match c.source {
                    aiden_skills::SkillSource::Configured => {
                        aiden_feature_settings::workspace_settings::WorkspaceSkillSource::Configured
                    }
                    aiden_skills::SkillSource::Workspace => {
                        aiden_feature_settings::workspace_settings::WorkspaceSkillSource::Workspace
                    }
                    aiden_skills::SkillSource::Global => {
                        aiden_feature_settings::workspace_settings::WorkspaceSkillSource::Global
                    }
                    aiden_skills::SkillSource::Builtin => {
                        aiden_feature_settings::workspace_settings::WorkspaceSkillSource::Builtin
                    }
                },
                available: c.available,
                unavailable_reason: c.unavailable_reason,
                off_here: c.off_here,
                user_only: c.user_only,
            })
            .collect()
    }
    fn ws_disabled_skills(&self) -> Vec<String> {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return Vec::new();
        };
        self.services
            .stores
            .get_workspace(&ws_id)
            .ok()
            .flatten()
            .and_then(|v| v.get("disabledSkills").and_then(Value::as_array).cloned())
            .map(|arr| arr.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    }
    fn ws_set_disabled_skills(&mut self, disabled: Vec<String>) {
        let list = (!disabled.is_empty()).then(|| Value::Array(disabled.into_iter().map(Value::from).collect()));
        let saved_for = self.save_workspace_field("disabledSkills", list, "Couldn't save this skill choice.");
        if let (Some(ws_id), Some(skills)) = (saved_for, &self.services.skills) {
            skills.invalidate(Some(&ws_id));
        }
    }
    fn ws_connectors(&self) -> Vec<aiden_feature_settings::workspace_settings::WorkspaceConnectorItem> {
        let servers = self.services.mcp.configured_servers();
        let live_map: std::collections::BTreeMap<String, aiden_mcp::status_events::McpLiveStatus> =
            self.services.mcp.live_statuses().into_iter().map(|st| (st.server_id.clone(), st)).collect();
        servers
            .into_iter()
            .map(|server| {
                let live_view = live_map.get(&server.id).map(|st| aiden_mcp::preset_state::McpLiveStatusView {
                    state: st.state.map(|s| s.as_str().to_owned()),
                    needs_sign_in: st.needs_sign_in,
                    error: st.error.clone(),
                    tool_count: st.tool_count,
                });
                let line = aiden_mcp::preset_state::mcp_live_status_view(live_view.as_ref(), server.enabled);
                let failing = line.as_ref().is_some_and(|l| l.tone == aiden_mcp::preset_state::McpLiveTone::Red);
                aiden_feature_settings::workspace_settings::WorkspaceConnectorItem {
                    id: server.id,
                    name: server.name,
                    enabled: server.enabled,
                    exposure: Some(server.exposure.as_str().to_owned()),
                    live_label: line.as_ref().map(|l| l.label.clone()),
                    live_error: line.and_then(|l| l.error),
                    failing,
                }
            })
            .collect()
    }
    fn ws_disabled_mcp_server_ids(&self) -> Vec<String> {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return Vec::new();
        };
        self.services
            .stores
            .get_workspace(&ws_id)
            .ok()
            .flatten()
            .and_then(|v| v.get("disabledMcpServerIds").and_then(Value::as_array).cloned())
            .map(|arr| arr.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    }
    fn ws_set_disabled_mcp_server_ids(&mut self, disabled: Vec<String>) {
        let list = (!disabled.is_empty()).then(|| Value::Array(disabled.into_iter().map(Value::from).collect()));
        self.save_workspace_field("disabledMcpServerIds", list, "Couldn't save this connector choice.");
    }
    fn ws_open_skills_settings(&mut self, _tx: &mut Tx) {
        self.close_workspace_settings();
        self.settings_ui.section = aiden_settings_core::SettingsSection::Skills;
        App::navigate(self, aiden_shell_core::route::Route::Settings { section: Some("skills".to_owned()) });
    }
    fn ws_open_connectors_settings(&mut self, _tx: &mut Tx) {
        self.close_workspace_settings();
        self.settings_ui.section = aiden_settings_core::SettingsSection::Mcp;
        App::navigate(self, aiden_shell_core::route::Route::Settings { section: Some("mcp".to_owned()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_pins_inline_when_wide_and_floats_when_narrow() {
        let wide = resolve_panel_layout(DEFAULT_PANEL_WIDTH, 1600.0);
        assert!(wide.inline);
        assert_eq!(wide.width, 560.0);

        let narrow = resolve_panel_layout(DEFAULT_PANEL_WIDTH, 900.0);
        assert!(!narrow.inline);
        assert!(narrow.width <= 900.0 - PANEL_EDGE_GUTTER);
    }

    #[test]
    fn restore_reads_saved_open_width_and_tabs() {
        let mut obj = Object::new();
        obj.insert(ENVIRONMENT_OPEN_STORAGE_KEY, Value::from("1"));
        obj.insert(ENVIRONMENT_WIDTH_STORAGE_KEY, Value::from("544"));
        obj.insert(ENVIRONMENT_TABS_STORAGE_KEY, Value::from("files,context"));
        obj.insert(ENVIRONMENT_TAB_STORAGE_KEY, Value::from("context"));
        let restored = EnvironmentUi::restore(&obj);
        assert!(restored.tools_open);
        assert_eq!(restored.width, 544.0);
        assert_eq!(restored.open_tabs, vec![EnvironmentTab::Files, EnvironmentTab::Context]);
        assert_eq!(restored.active_tab, EnvironmentTab::Context);
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=Aiden Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"])
            .args(args)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn line_counts_add_tracked_diff_and_untracked_text_lines() {
        let dir = tempfile::tempdir().expect("tempdir");
        git(dir.path(), &["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").expect("write");
        git(dir.path(), &["add", "a.txt"]);
        git(dir.path(), &["commit", "-q", "-m", "init"]);
        // One line replaced (+1 -1), one appended (+1), and an untracked two-line file (+2).
        std::fs::write(dir.path().join("a.txt"), "one\nTWO\nthree\nfour\n").expect("write");
        std::fs::write(dir.path().join("new.txt"), "x\ny\n").expect("write");
        assert_eq!(workspace_line_counts(dir.path()), (4, 1));
        // The synchronous probe leaves the totals to the background read.
        let probe = probe_git_info(dir.path());
        assert_eq!((probe.changed_files, probe.additions, probe.deletions), (2, 0, 0));
    }

    #[test]
    fn resolve_chat_card_inset_docks_on_narrower_window_and_floats_when_too_tight() {
        // Wide enough that centered column clears the card -> inset 0
        assert_eq!(resolve_chat_card_inset(1800.0, 832.0, 392.0, 24.0, 12.0, 560.0), 0.0);
        // Narrower window (e.g. 1200px) -> docks beside chat with positive inset
        let docked = resolve_chat_card_inset(1200.0, 832.0, 392.0, 24.0, 12.0, 560.0);
        assert!(docked > 0.0, "expected positive docking inset at 1200px, got {docked}");
        // Too tight (e.g. 880px) -> column would drop below 560 -> floats (inset 0)
        assert_eq!(resolve_chat_card_inset(880.0, 832.0, 392.0, 24.0, 12.0, 560.0), 0.0);
    }
}
