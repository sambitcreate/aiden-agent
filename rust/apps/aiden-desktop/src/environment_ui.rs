//! Unified Environment work surface, Quick View, Git branch picker, Files editor (with
//! live agent-edit refresh and GuardedHistory unsaved-edit blocking), Context inspector,
//! and Workspace settings dialog (`renderer/components/environment-panel.tsx`,
//! `renderer/lib/environment-panel-layout.ts`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_icons::lucide;
use aiden_json::{Object, Value};
use aiden_shell::host::{GitInfo, TopBarToolTab, TopBarTools, WorkspaceChipAction, WorkspaceChipMenuInfo};
use aiden_shell::look::HEADER_BAND;
use aiden_shell::top_bar::{ENVIRONMENT_TOGGLE_KEY, QUICK_VIEW_TOGGLE_KEY};
use aiden_shell::workbench::{
    StripKeys, WorkbenchLook, WorkbenchPanel, WorkbenchResize, WorkbenchState, WorkbenchStrip, WorkbenchTab,
    WorkbenchUi, WorkbenchView, WorkbenchWidth, workbench_panel,
};
use aiden_shell_core::environment_layout;
use aiden_shell_core::environment_panel::{
    EnvironmentNavigationStorage, EnvironmentPanelTab, EnvironmentReviewMode, environment_navigation_owner,
    parse_environment_panel_tab, restore_environment_chat_navigation, reveal_browser_for_chat,
    save_environment_chat_tabs, save_environment_review_mode,
};
use aiden_shell_core::history::BlockerId;
use aiden_shell_core::route::Route;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::{Pal, Type};
use rune::{El, Key, TextEdit, Tx, col, el, row, text, text_input};

use crate::app::App;
use crate::hosts::kit;
use crate::ui_state;

/// Default width when side-by-side (`DEFAULT_PANEL_WIDTH`).
pub const DEFAULT_PANEL_WIDTH: f32 = environment_layout::DEFAULT_PANEL_WIDTH as f32;
/// Minimum width (`MIN_PANEL_WIDTH`).
pub const MIN_PANEL_WIDTH: f32 = environment_layout::MIN_PANEL_WIDTH as f32;
/// Maximum width (`MAX_PANEL_WIDTH`).
pub const MAX_PANEL_WIDTH: f32 = environment_layout::MAX_PANEL_WIDTH as f32;
/// Minimum conversation column kept beside an inline panel (`MIN_CONVERSATION_WIDTH`).
pub const MIN_CONVERSATION_WIDTH: f32 = environment_layout::MIN_CONVERSATION_WIDTH as f32;
/// Edge gutter when floating (`PANEL_EDGE_GUTTER`).
pub const PANEL_EDGE_GUTTER: f32 = environment_layout::PANEL_EDGE_GUTTER as f32;
/// Quick View nominal width (`QUICK_VIEW_WIDTH`).
pub const QUICK_VIEW_WIDTH: f32 = environment_layout::QUICK_VIEW_WIDTH as f32;
/// Gap between docked surfaces (`SURFACE_GAP`).
pub const SURFACE_GAP: f32 = environment_layout::SURFACE_GAP as f32;
/// Below this column width the chat stops making room and Quick View floats over it (`MIN_DOCKED_CHAT_COLUMN_WIDTH`).
pub const MIN_DOCKED_CHAT_COLUMN_WIDTH: f32 = environment_layout::MIN_DOCKED_CHAT_COLUMN_WIDTH as f32;

pub const ENVIRONMENT_OPEN_STORAGE_KEY: &str = "aiden-agent.environment.open";
pub const ENVIRONMENT_WIDTH_STORAGE_KEY: &str = "aiden-agent.environment.width";
pub use aiden_shell_core::environment_panel::{ENVIRONMENT_TAB_STORAGE_KEY, ENVIRONMENT_TABS_STORAGE_KEY};

use aiden_feature_design_mode::panels::layout::SAVED_WORKBENCH_STORAGE_KEY;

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
pub const TAB_SUBAGENTS_KEY: &str = "environment-tab-subagents";
pub const TAB_ARTIFACTS_KEY: &str = "environment-tab-artifacts";
pub const TAB_DEVICES_KEY: &str = "environment-tab-devices";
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
/// The create-worktree form's branch name (`New isolated worktree…`).
pub const NEW_WORKTREE_NAME_KEY: &str = "new-worktree-name-input";
/// Cancel button inside the branch / worktree create form.
pub const WORKTREE_CANCEL_KEY: &str = "branch-create-cancel";
/// Submit button inside the branch / worktree create form (`Create workspace` / `Create`).
pub const WORKTREE_CREATE_KEY: &str = "branch-create-submit";
pub const FILE_EDITOR_KEY: &str = "file-editor-input";
pub const FILE_SAVE_KEY: &str = "file-save-btn";
/// NOTE O-browser12: the Files editor's "Open in Browser" (HTML and PDF files).
pub const FILE_OPEN_IN_BROWSER_KEY: &str = "file-open-in-browser-btn";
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
    Subagents,
    Artifacts,
    Devices,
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
            Self::Subagents => "subagents",
            Self::Artifacts => "artifacts",
            Self::Devices => "devices",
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
            Self::Subagents => "Subagents",
            Self::Artifacts => "Artifacts",
            // `DEVICE_PICKER_LABEL` / the launcher entry in `workspace-tool-launcher.tsx`.
            Self::Devices => "Device",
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
            Self::Subagents => TAB_SUBAGENTS_KEY,
            Self::Artifacts => TAB_ARTIFACTS_KEY,
            Self::Devices => TAB_DEVICES_KEY,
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
            "subagents" => Some(Self::Subagents),
            "artifacts" => Some(Self::Artifacts),
            "devices" => Some(Self::Devices),
            _ => None,
        }
    }

    pub const fn from_panel(tab: EnvironmentPanelTab) -> Self {
        match tab {
            EnvironmentPanelTab::NewTab => Self::NewTab,
            EnvironmentPanelTab::Files => Self::Files,
            EnvironmentPanelTab::Review => Self::Review,
            EnvironmentPanelTab::Browser => Self::Browser,
            EnvironmentPanelTab::Context => Self::Context,
            EnvironmentPanelTab::Terminal => Self::Terminal,
            EnvironmentPanelTab::Subagents => Self::Subagents,
            EnvironmentPanelTab::Artifacts => Self::Artifacts,
            EnvironmentPanelTab::Devices => Self::Devices,
        }
    }

    fn to_panel(self) -> Option<EnvironmentPanelTab> {
        parse_environment_panel_tab(Some(self.id()))
    }

    pub const fn from_top_bar(tab: TopBarToolTab) -> Self {
        match tab {
            TopBarToolTab::Files => Self::Files,
            TopBarToolTab::Review => Self::Review,
            TopBarToolTab::Browser => Self::Browser,
            TopBarToolTab::Devices => Self::Devices,
            TopBarToolTab::Context => Self::Context,
            TopBarToolTab::Subagents => Self::Subagents,
        }
    }

    pub const fn to_top_bar(self) -> Option<TopBarToolTab> {
        match self {
            Self::NewTab | Self::Terminal | Self::Artifacts => None,
            Self::Files => Some(TopBarToolTab::Files),
            Self::Review => Some(TopBarToolTab::Review),
            Self::Browser => Some(TopBarToolTab::Browser),
            Self::Devices => Some(TopBarToolTab::Devices),
            Self::Context => Some(TopBarToolTab::Context),
            Self::Subagents => Some(TopBarToolTab::Subagents),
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
    resolve_panel_layout_within(preferred_width, container_width, MIN_PANEL_WIDTH, MAX_PANEL_WIDTH)
}

/// [`resolve_panel_layout`] for a surface with its own width range (`PanelWidthBounds`).
pub fn resolve_panel_layout_within(
    preferred_width: f32,
    container_width: f32,
    min_width: f32,
    max_width: f32,
) -> PanelLayout {
    let bounds = environment_layout::PanelWidthBounds {
        min: f64::from(min_width),
        max: f64::from(max_width),
        default: f64::from(min_width),
    };
    let container = f64::from(container_width);
    let layout = environment_layout::resolve_environment_panel_layout(f64::from(preferred_width), container, bounds);
    let (min, max) = environment_layout::resolve_environment_panel_resize_bounds(container, layout.inline, bounds);
    PanelLayout { width: layout.width as f32, inline: layout.inline, min: min as f32, max: max as f32 }
}

/// `resolveChatCardInset`: see [`environment_layout::resolve_chat_card_inset`].
pub fn resolve_chat_card_inset(
    chat_width: f32,
    max_column_width: f32,
    card_inset: f32,
    content_gutter: f32,
    gap: f32,
    min_column_width: f32,
) -> f32 {
    environment_layout::resolve_chat_card_inset(environment_layout::ChatCardInset {
        chat_width: f64::from(chat_width),
        max_column_width: f64::from(max_column_width),
        card_inset: f64::from(card_inset),
        content_gutter: f64::from(content_gutter),
        gap: f64::from(gap),
        min_column_width: f64::from(min_column_width),
    }) as f32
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
    pub unborn: bool,
    pub github_url: Option<String>,
    pub branches: Vec<String>,
    pub changed_files: usize,
    pub ahead: usize,
    pub behind: usize,
    pub upstream: Option<String>,
    /// The remote default branch (`GitBranches.defaultBranch`): its row reads "Default branch".
    pub default_branch: Option<String>,
    /// Remote tracking refs (`GitBranches.remoteBranches`), listed disabled under the local ones.
    pub remote_branches: Vec<String>,
    pub additions: usize,
    pub deletions: usize,
}

/// `statusSummary(uncommitted, ahead, behind, upstream)` (`renderer/components/git-branch-picker.tsx`).
pub fn git_status_summary(uncommitted: usize, ahead: usize, behind: usize, upstream: Option<&str>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if uncommitted > 0 {
        parts.push(format!("{uncommitted} change{}", if uncommitted == 1 { "" } else { "s" }));
    }
    if ahead > 0 {
        parts.push(format!("\u{2191}{ahead}"));
    }
    if behind > 0 {
        parts.push(format!("\u{2193}{behind}"));
    }
    if let Some(upstream) = upstream.filter(|u| !u.is_empty()) {
        parts.push(format!("{upstream} (last fetched)"));
    }
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

impl WorkspaceGitProbe {
    pub fn to_git_info(&self) -> GitInfo {
        GitInfo { is_repo: self.is_repo, branch: self.branch.clone(), detached: self.detached }
    }

    /// `currentSummary` (`renderer/components/git-branch-picker.tsx`): `"No commits yet"` on an
    /// unborn branch, followed by uncommitted / ahead / behind / upstream counts separated by ` · `.
    pub fn current_summary(&self) -> Option<String> {
        let status = git_status_summary(self.changed_files, self.ahead, self.behind, self.upstream.as_deref());
        let mut parts = Vec::new();
        if self.unborn {
            parts.push("No commits yet".to_owned());
        }
        if let Some(status) = status {
            parts.push(status);
        }
        (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
    }
}

/// A failed save of the open file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSaveError {
    /// The file changed since it was opened, so only reloading it can help.
    pub changed_on_disk: bool,
    pub message: String,
    /// Reload was pressed: the edits go only once that is confirmed.
    pub confirming_reload: bool,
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
    /// The chat whose tabs these are, and the key they are saved under.
    pub navigation_chat: Option<String>,
    pub navigation_owner: Option<String>,
    /// `navigation_chat` is the new chat being written on `/`, not sent yet.
    pub navigation_draft: bool,
    /// The tabs and the selected tab as last saved for `navigation_owner`.
    pub saved_navigation: Option<(Vec<EnvironmentTab>, EnvironmentTab)>,
    /// The tab strip's Open tabs list and the divider's drag.
    pub workbench: WorkbenchUi,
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
    /// The started-chat branch menu is naming a new isolated worktree (`git:createWorktree`).
    pub create_worktree_open: bool,
    /// True when the branch picker was opened programmatically (e.g. `/worktree` on a started chat).
    pub branch_picker_programmatic: bool,
    /// True when the started-chat branch picker was opened from the composer branch chip (or `/worktree`).
    pub branch_picker_from_composer: bool,
    /// Branches checked out in another worktree of this repository, with that worktree's path
    /// (`useGitWorktrees` while the branch list shows): their rows are disabled and say where.
    pub branch_worktrees: Vec<(String, String)>,
    /// True while the branch/worktree create name input has focus (for `Input` fill depth).
    pub create_name_focused: bool,
    pub new_branch_name: TextEdit,
    /// Files tab state.
    pub files_workspace_folder: Option<PathBuf>,
    pub files_list: Vec<String>,
    /// The workspace file index the Files tree shows (`useFileIndex`), sorted like the panel.
    pub files_index: Vec<aiden_remote_host::workspace_files::WorkspaceFileEntry>,
    /// Expanded directory paths of the Files tree (`expanded`).
    pub files_expanded: BTreeSet<String>,
    pub open_file: Option<String>,
    pub file_editor: TextEdit,
    pub file_saved_content: String,
    pub file_load_error: Option<String>,
    /// The version of the file the editor opened or last saved: a save never replaces another one.
    pub file_version: String,
    /// Why the last save failed (`saveError`).
    pub file_save_error: Option<FileSaveError>,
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
            navigation_chat: None,
            navigation_owner: None,
            navigation_draft: false,
            saved_navigation: None,
            workbench: WorkbenchUi::default(),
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
            create_worktree_open: false,
            branch_picker_programmatic: false,
            branch_picker_from_composer: false,
            branch_worktrees: Vec::new(),
            create_name_focused: false,
            new_branch_name: TextEdit::default(),
            files_workspace_folder: None,
            files_list: Vec::new(),
            files_index: Vec::new(),
            files_expanded: BTreeSet::new(),
            open_file: None,
            file_editor: TextEdit::default(),
            file_saved_content: String::new(),
            file_load_error: None,
            file_version: String::new(),
            file_save_error: None,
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

/// The saved layout preferences as the panel's navigation storage.
struct SavedUi<'a>(&'a mut Object);

impl EnvironmentNavigationStorage for SavedUi<'_> {
    fn get_item(&self, key: &str) -> Option<String> {
        self.0.get(key).and_then(Value::as_str).map(str::to_owned)
    }
    fn set_item(&mut self, key: &str, value: &str) {
        self.0.insert(key, Value::from(value));
    }
    fn remove_item(&mut self, key: &str) {
        self.0.remove(key);
    }
}

impl EnvironmentUi {
    /// Writes the open chat's tabs into `saved`; a page that is not a chat writes none.
    fn save_navigation(&mut self, saved: &mut Object) {
        let Some(owner) = &self.navigation_owner else { return };
        let mut tabs: Vec<EnvironmentPanelTab> = self.open_tabs.iter().filter_map(|tab| tab.to_panel()).collect();
        // Browser pages are the strip's own tabs, so the open tool list may not name Browser.
        if self.active_tab == EnvironmentTab::Browser && !tabs.contains(&EnvironmentPanelTab::Browser) {
            tabs.push(EnvironmentPanelTab::Browser);
        }
        if let Some(tab) = self.active_tab.to_panel() {
            save_environment_chat_tabs(&mut SavedUi(saved), owner, tab, &tabs);
        }
        self.saved_navigation = Some((self.open_tabs.clone(), self.active_tab));
    }

    /// Opens `tab` in the strip and selects it (`openEnvironmentTab`): it takes the launcher's place.
    pub fn select_tab(&mut self, tab: EnvironmentTab) {
        let launcher = self.open_tabs.iter().position(|open| *open == EnvironmentTab::NewTab);
        if tab == EnvironmentTab::Browser {
            // Its pages are the tabs.
            self.open_tabs.retain(|open| *open != EnvironmentTab::NewTab);
        } else if !self.open_tabs.contains(&tab) {
            match launcher {
                Some(index) => self.open_tabs[index] = tab,
                None => self.open_tabs.push(tab),
            }
        }
        self.active_tab = tab;
    }

    /// Restores persisted Environment and Quick View open/width/tab state from `rust-ui-state.json`.
    pub fn restore(saved: &Object) -> Self {
        let mut state =
            Self { quick_view_open: crate::quick_view::QuickViewState::saved_open(saved), ..Self::default() };
        if let Some(open) = saved.get(ENVIRONMENT_OPEN_STORAGE_KEY).and_then(Value::as_str) {
            state.tools_open = open == "1";
        }
        state.width = WorkbenchWidth::restore(
            saved.get(ENVIRONMENT_WIDTH_STORAGE_KEY).and_then(Value::as_str),
            environment_layout::ENVIRONMENT_PANEL_WIDTH_BOUNDS,
        )
        .preferred as f32;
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
    github_repository_url(&format!("github.com/{rest}"))
}

/// `githubRepositoryUrl`: the github.com page for a repository's canonical key
/// (`host/owner/name`), `None` when it is hosted elsewhere or is not a plain owner/name pair.
pub fn github_repository_url(canonical_key: &str) -> Option<String> {
    let mut parts = canonical_key.split('/');
    let (host, owner, name) = (parts.next()?, parts.next()?, parts.next()?);
    let segment =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if host != "github.com"
        || parts.next().is_some()
        || !segment(owner)
        || !segment(name)
        || owner.starts_with('.')
        || matches!(name, "." | "..")
    {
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
    let unborn = run_git(folder, &["rev-parse", "--verify", "HEAD"]).is_none();
    let github_url = run_git(folder, &["remote", "get-url", "origin"]).and_then(|u| github_url_from_remote(&u));
    let mut branches: Vec<String> = run_git(folder, &["branch", "--format=%(refname:short)"])
        .map(|out| out.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect())
        .unwrap_or_default();
    if unborn
        && let Some(ref b) = branch
        && !branches.contains(b)
    {
        branches.insert(0, b.clone());
    }
    let porcelain = run_git(folder, &["status", "--porcelain"]).unwrap_or_default();
    let changed_files = porcelain.lines().filter(|l| !l.trim().is_empty()).count();
    // Line totals are read off the UI thread by `refresh_workspace_line_counts`.
    WorkspaceGitProbe {
        folder: Some(folder_str),
        is_repo: true,
        branch,
        detached,
        unborn,
        github_url,
        branches,
        changed_files,
        ahead: 0,
        behind: 0,
        upstream: None,
        default_branch: None,
        remote_branches: Vec::new(),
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

/// `expandAncestors(path, expanded)`.
fn expand_file_ancestors(path: &str, expanded: &mut BTreeSet<String>) {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    let mut parent = String::new();
    for part in parts {
        if !parent.is_empty() {
            parent.push('/');
        }
        parent.push_str(part);
        expanded.insert(parent.clone());
    }
}

/// The tree rows `visibleEntries` shows: an entry whose every ancestor is expanded.
fn visible_file_entries<'a>(
    entries: &'a [aiden_remote_host::workspace_files::WorkspaceFileEntry],
    expanded: &BTreeSet<String>,
) -> Vec<&'a aiden_remote_host::workspace_files::WorkspaceFileEntry> {
    entries
        .iter()
        .filter(|entry| {
            let mut current = String::new();
            entry.parent_path.is_empty()
                || entry.parent_path.split('/').all(|ancestor| {
                    if !current.is_empty() {
                        current.push('/');
                    }
                    current.push_str(ancestor);
                    expanded.contains(&current)
                })
        })
        .collect()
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

/// What was open before design mode took the panel's room (`SavedWorkbench`), kept across a
/// relaunch in `aiden-agent.design.saved-workbench`.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedWorkbench {
    pub tab: EnvironmentTab,
    /// The chat whose `tab` this is, or `None` when no chat was open.
    pub tab_owner: Option<String>,
    pub tools_open: bool,
    pub quick_view_open: bool,
    pub width: f32,
}

impl SavedWorkbench {
    /// Reads the saved snapshot; anything malformed is no snapshot.
    pub fn restore(saved: &Object) -> Option<Self> {
        let raw = saved.get(SAVED_WORKBENCH_STORAGE_KEY)?.as_str()?;
        let value = aiden_json::parse(raw).ok()?;
        let flag = |key: &str| value.get(key).and_then(Value::as_bool) == Some(true);
        (value.get("version").and_then(Value::as_f64) == Some(1.0)).then_some(())?;
        Some(Self {
            tab: value.get("tab").and_then(Value::as_str).and_then(EnvironmentTab::parse)?,
            tab_owner: value.get("tabOwner").and_then(Value::as_str).map(str::to_owned),
            tools_open: flag("toolsOpen"),
            quick_view_open: flag("quickViewOpen"),
            width: value.get("width").and_then(Value::as_f64).filter(|w| w.is_finite())? as f32,
        })
    }

    fn to_json(&self) -> String {
        let mut out = Object::new();
        out.insert("version", Value::from(1));
        out.insert("tab", Value::from(self.tab.id()));
        out.insert("tabOwner", self.tab_owner.as_deref().map_or(Value::Null, Value::from));
        out.insert("toolsOpen", Value::from(self.tools_open));
        out.insert("quickViewOpen", Value::from(self.quick_view_open));
        out.insert("width", Value::from(f64::from(self.width.round())));
        aiden_json::to_string(&Value::Object(out))
    }
}

/// Where a new isolated worktree was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeForm {
    /// The branch menu's form.
    Menu,
    /// `/worktree <branch>`.
    Slash,
}

/// A worktree that is made and set up, and the chat the person asked for it in.
#[derive(Debug)]
pub struct ReadyWorktree {
    id: String,
    from: WorktreeForm,
    chat: Option<String>,
    draft_id: String,
}

impl App {
    /// `useDesignWorkbenchSuspension`: closes the Environment panel and Quick View while a design
    /// chat shows, and gives back their tab, width and open state when it no longer does.
    pub(crate) fn sync_design_workbench_suspension(&mut self) {
        let active = self.is_open_chat_design_mode_on();
        if active == self.design_pane.last_design_active {
            return;
        }
        self.design_pane.last_design_active = active;
        let open_chat = self.open_chat_id().map(str::to_owned);
        if active {
            // A snapshot that outlived a relaunch holds what was open before entry only while
            // both surfaces are still closed; an open one means it is stale.
            if self.design_pane.saved_workbench.is_none()
                || self.environment_ui.tools_open
                || self.environment_ui.quick_view_open
            {
                let snapshot = SavedWorkbench {
                    tab: self.environment_ui.active_tab,
                    tab_owner: open_chat,
                    tools_open: self.environment_ui.tools_open,
                    quick_view_open: self.environment_ui.quick_view_open,
                    width: self.environment_ui.width,
                };
                ui_state::persist(self, SAVED_WORKBENCH_STORAGE_KEY, &snapshot.to_json());
                self.design_pane.saved_workbench = Some(snapshot);
            }
            if self.environment_ui.tools_open {
                self.browser_hide_native_pages();
            }
            self.environment_ui.tools_open = false;
            self.environment_ui.quick_view_open = false;
        } else if let Some(saved) = self.design_pane.saved_workbench.take() {
            ui_state::remove(self, SAVED_WORKBENCH_STORAGE_KEY);
            self.environment_ui.width = saved.width;
            let same_owner = saved.tab_owner.is_none() || open_chat.is_none() || saved.tab_owner == open_chat;
            if same_owner {
                self.environment_ui.select_tab(saved.tab);
            }
            self.environment_ui.tools_open = saved.tools_open;
            self.environment_ui.quick_view_open = saved.quick_view_open;
        }
        self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
        self.persist_environment_state();
    }

    /// Saves the panel's open state and width, and the open chat's tabs. A page that is not a chat
    /// has no tabs of its own to save.
    fn persist_environment_state(&mut self) {
        let mut saved = ui_state::load(self);
        let open = if self.environment_ui.tools_open { "1" } else { "0" };
        saved.insert(ENVIRONMENT_OPEN_STORAGE_KEY, Value::from(open));
        saved.insert(ENVIRONMENT_WIDTH_STORAGE_KEY, Value::from(format!("{}", self.environment_ui.width.round())));
        self.environment_ui.save_navigation(&mut saved);
        ui_state::replace(self, saved);
    }

    /// Gives the open chat its own tabs (`restoreEnvironmentChatNavigation`), after saving what the
    /// chat it left had open. While the same chat stays open, saves tabs that changed. The new chat
    /// on `/` owns its tabs like any other and keeps them once it is sent.
    pub(crate) fn sync_environment_navigation(&mut self) {
        let draft = matches!(self.route(), Route::Home);
        if draft && !self.ready {
            // Launch may still replace `/` with the latest chat.
            return;
        }
        let chat = if draft { Some(self.draft_id.clone()) } else { self.open_chat_id().map(str::to_owned) };
        let same = chat == self.environment_ui.navigation_chat;
        let sent = same && !draft && self.environment_ui.navigation_draft;
        let draft_owner = draft.then(|| {
            let workspace = crate::workspaces::effective_composer_workspace_id(self);
            environment_navigation_owner(
                workspace.as_deref().or(Some(aiden_chats::DEFAULT_WORKSPACE_ID)),
                &self.draft_id,
            )
        });
        self.environment_ui.navigation_draft = draft;
        if sent && let Some(chat) = &chat {
            // Sending may have given the chat a folder of its own; its tabs go with it.
            let owner = self.environment_owner_of(chat);
            if self.environment_ui.navigation_owner.as_ref() != Some(&owner) {
                self.environment_ui.navigation_owner = Some(owner);
                self.environment_ui.saved_navigation = None;
            }
        }
        if same && (draft_owner.is_none() || draft_owner == self.environment_ui.navigation_owner) {
            let ui = &self.environment_ui;
            if ui.navigation_owner.is_some()
                && ui.saved_navigation.as_ref().is_none_or(|(tabs, tab)| *tabs != ui.open_tabs || *tab != ui.active_tab)
            {
                let mut saved = ui_state::load(self);
                self.environment_ui.save_navigation(&mut saved);
                ui_state::replace(self, saved);
            }
            return;
        }
        let owner = draft_owner.or_else(|| chat.as_deref().map(|chat| self.environment_owner_of(chat)));
        let side =
            self.terminal.placement == aiden_feature_terminal::TerminalPlacement::Side && self.terminal.is_open();
        let before = ui_state::load(self);
        let mut saved = before.clone();
        self.environment_ui.save_navigation(&mut saved);
        let restored = restore_environment_chat_navigation(&mut SavedUi(&mut saved), owner.as_deref(), side);
        let ui = &mut self.environment_ui;
        ui.open_tabs = restored.open_tabs.into_iter().map(EnvironmentTab::from_panel).collect();
        ui.active_tab = EnvironmentTab::from_panel(restored.tools_tab);
        ui.review_subtab = match restored.review_mode {
            EnvironmentReviewMode::Changes => ReviewSubtab::Changes,
            EnvironmentReviewMode::Compare => ReviewSubtab::Compare,
        };
        ui.navigation_chat = chat;
        ui.navigation_owner = owner;
        ui.saved_navigation = None;
        ui.workbench.dismiss_menu();
        ui.save_navigation(&mut saved);
        ui_state::replace_if_changed(self, &before, saved);
    }

    fn environment_owner_of(&self, chat_id: &str) -> String {
        let meta = self.services.chats.get_meta(chat_id).ok().flatten();
        let workspace = meta.as_ref().and_then(|meta| meta.get("workspaceId")).and_then(Value::as_str);
        environment_navigation_owner(workspace.or(Some(aiden_chats::DEFAULT_WORKSPACE_ID)), chat_id)
    }

    /// An agent showed a page in a chat that is not in front (`browser:event` "show"): that chat
    /// opens on Browser when it returns.
    pub(crate) fn reveal_browser_in_background(&mut self, workspace_id: &str, chat_id: &str) {
        let mut saved = ui_state::load(self);
        reveal_browser_for_chat(&mut SavedUi(&mut saved), &environment_navigation_owner(Some(workspace_id), chat_id));
        ui_state::replace(self, saved);
    }

    /// Chooses Review's mode, for this chat.
    pub fn set_review_mode(&mut self, mode: ReviewSubtab) {
        self.environment_ui.review_subtab = mode;
        let Some(owner) = self.environment_ui.navigation_owner.clone() else { return };
        let mut saved = ui_state::load(self);
        let mode = match mode {
            ReviewSubtab::Changes => EnvironmentReviewMode::Changes,
            ReviewSubtab::Compare => EnvironmentReviewMode::Compare,
        };
        save_environment_review_mode(&mut SavedUi(&mut saved), &owner, mode);
        ui_state::replace(self, saved);
    }

    pub(crate) fn active_environment_folder(&self) -> Option<PathBuf> {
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

    /// Returns the workspace permission (`"full"`, `"ask"`, `"none"`) for `workspace_id`; one with
    /// no saved permission is `"ask"` (`config-store-core.ts` `normalizeWorkspace`).
    pub fn workspace_permission_for(&self, workspace_id: &str) -> String {
        self.services
            .stores
            .local
            .load_shared()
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
            .unwrap_or_else(|| "ask".to_owned())
    }

    /// Changes a workspace's folder access. What runs there stops first, and its scheduled tasks
    /// come back unless it lost access (`workspaceApplicationService.update`).
    pub fn set_workspace_permission(&mut self, workspace_id: &str, permission: &str) {
        if let Err(error) = self.update_workspace_permission(workspace_id, permission) {
            self.toast_error_now("Couldn't change access.", Some(&error));
        }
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
        // NOTE DS-git: the top bar's Git info is a display query: cached for five seconds and
        // refreshed from `git:changed`/`chats:settled`/window activation
        // (`renderer/lib/git-query-sync.ts`) instead of five Git spawns on every refresh.
        let mut probe = {
            let git = crate::workspace_folder::shared_git_service(self);
            let now = self.now();
            let info = self.git_queries.read_info(&git, &ws.id, Path::new(folder), now);
            let branches = self.git_queries.read_branches(&git, &ws.id, Path::new(folder), now);
            match (info, branches) {
                (Some(info), branches) => {
                    let branches = branches.unwrap_or(Value::Null);
                    let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
                    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0) as usize;
                    let bool_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
                    let arr = |k: &str| branches.get(k).and_then(Value::as_array);
                    let list_of = |k| {
                        arr(k)
                            .map_or_else(Vec::new, |l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    };
                    let is_repo = bool_of(&info, "isRepo");
                    let github_url = if is_repo && bool_of(&info, "hasRemote") {
                        previous.github_url.clone().filter(|_| previous.folder.as_deref() == Some(folder)).or_else(
                            || {
                                run_git(Path::new(folder), &["remote", "get-url", "origin"])
                                    .and_then(|u| github_url_from_remote(&u))
                            },
                        )
                    } else {
                        None
                    };
                    WorkspaceGitProbe {
                        folder: Some(folder.to_owned()),
                        is_repo,
                        branch: str_of(&info, "branch"),
                        detached: bool_of(&info, "detached"),
                        unborn: bool_of(&info, "unborn"),
                        github_url,
                        branches: list_of("branches"),
                        changed_files: num(&info, "uncommitted"),
                        ahead: num(&info, "ahead"),
                        behind: num(&info, "behind"),
                        upstream: str_of(&info, "upstream"),
                        default_branch: str_of(&branches, "defaultBranch").or_else(|| str_of(&info, "defaultBranch")),
                        remote_branches: list_of("remoteBranches"),
                        additions: 0,
                        deletions: 0,
                    }
                }
                _ => probe_git_info(Path::new(folder)),
            }
        };
        if probe.folder == previous.folder && probe.changed_files > 0 {
            // Keep the last known totals until the background read below answers.
            probe.additions = previous.additions;
            probe.deletions = previous.deletions;
        }
        // The composer's branch chip follows the same read, so a branch learned after the draft
        // mounted still shows (`useGitBranches` shares the display query).
        let branch = probe.branch.clone();
        let id = ws.id.clone();
        if self.workspace_folder.cached_branch.as_ref().and_then(|(_, branch)| branch.clone()) != branch {
            self.workspace_folder.cached_branch = Some((id, branch));
            crate::worktree_send::refresh_branches(self);
        }
        self.environment_ui.git_probe = probe;
        self.refresh_workspace_line_counts();
    }

    /// `useGitWorktrees(workspaceId, open && showBranchList && !createMode)`: the branches checked
    /// out in this repository's other worktrees, read when the branch list is shown.
    pub fn refresh_branch_worktrees(&mut self) {
        let probe = &self.environment_ui.git_probe;
        let Some(folder) = probe.folder.clone().filter(|_| probe.is_repo) else {
            self.environment_ui.branch_worktrees.clear();
            return;
        };
        let git = crate::workspace_folder::shared_git_service(self);
        // A failed read shows no badges, as React's query leaves `worktrees.data` empty.
        self.environment_ui.branch_worktrees = git
            .worktrees(Path::new(&folder), None)
            .map(|list| {
                list.into_iter()
                    .filter(|w| !w.current)
                    .filter_map(|w| w.branch.map(|b| (b, w.path.to_string_lossy().into_owned())))
                    .collect()
            })
            .unwrap_or_default();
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
            move_chat: self.open_chat_id().map(|chat_id| aiden_shell::host::MoveChatItem {
                attach: ws.no_workspace,
                disabled: crate::attach_workspace::blocked_reason(self, chat_id).is_some(),
            }),
        })
    }

    /// Available width for the chat + Environment panel container (viewport minus open sidebar).
    /// The docked Environment panel's width beside the chat column (`view.rs` lays it out in a
    /// row with the chat shell on Home and chat routes), or 0 when it floats or is closed.
    pub fn docked_environment_panel_width(&self) -> f32 {
        let chat_route =
            matches!(self.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. });
        let cw = self.environment_container_width();
        if chat_route && self.environment_ui.is_docked(cw) {
            resolve_panel_layout(self.environment_ui.width, cw).width
        } else {
            0.0
        }
    }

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
            git_dimmed: self.environment_ui.git_busy,
            subagents_enabled: self.subagents_enabled(),
            devices_enabled: self.devices.devices_enabled(),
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
            WorkspaceChipAction::MoveChat => {
                if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
                    crate::attach_workspace::open(self, &chat_id, tx);
                }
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
        let env_tab = EnvironmentTab::from_top_bar(tab);
        if self.environment_ui.git_busy
            || (env_tab == EnvironmentTab::Devices && !environment_tab_available(self, env_tab))
        {
            return;
        }
        self.refresh_workspace_git_probe();
        self.bump_browser_nav_intent();
        if env_tab != EnvironmentTab::Browser {
            self.browser_hide_native_pages();
        }
        self.environment_ui.tools_open = true;
        self.environment_ui.select_tab(env_tab);
        if let Some(sub) = review_subtab {
            self.set_review_mode(sub);
        }
        self.environment_ui.front_surface = FrontSurface::Tools;
        if opener.is_some() {
            self.environment_ui.tools_opener = opener;
        }
        if env_tab == EnvironmentTab::Files {
            self.refresh_workspace_files();
        }
        if env_tab == EnvironmentTab::Browser {
            let ws = self.active_browser_workspace_id();
            let state = self.services.browser.get_state(&ws);
            self.accept_browser_snapshot(state);
            if let Some(active) = self.visible_browser_active_tab() {
                let res = self.services.browser.present_tab(&ws, &active.id, true, None, None);
                self.accept_browser_snapshot(res.state);
            }
        }
        self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
        self.persist_environment_state();
        if env_tab == EnvironmentTab::Devices {
            tx.focus(selected_strip_key(self), true);
        } else if env_tab != EnvironmentTab::Browser {
            tx.focus(env_tab.tab_key(), true);
        }
    }

    /// Opens or focuses an Environment tab (including `NewTab`, `Terminal`, and `Artifacts`).
    pub fn open_environment_tab(&mut self, tab: EnvironmentTab, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        if tab == EnvironmentTab::Terminal {
            self.open_environment_terminal_tab(tx);
            crate::terminal::reveal_in_side_panel(self, tx);
            return;
        }
        if let Some(top_bar_tab) = tab.to_top_bar() {
            return self.show_environment_tools(top_bar_tab, None, None, tx);
        }
        self.bump_browser_nav_intent();
        self.browser_hide_native_pages();
        let is_artifacts = tab == EnvironmentTab::Artifacts;
        if !is_artifacts {
            self.browser.launcher_url = TextEdit::new("");
            self.browser.launcher_error = None;
        }
        self.environment_ui.tools_open = true;
        self.environment_ui.select_tab(if is_artifacts { tab } else { EnvironmentTab::NewTab });
        self.environment_ui.front_surface = FrontSurface::Tools;
        self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
        self.persist_environment_state();
        let key = if is_artifacts { selected_strip_key(self) } else { EnvironmentTab::NewTab.tab_key().to_owned() };
        tx.focus(key, true);
    }

    /// Opens and selects the Environment panel's Terminal tab (used when docking terminal to side).
    pub fn open_environment_terminal_tab(&mut self, _tx: &mut Tx) {
        self.environment_ui.tools_open = true;
        self.environment_ui.select_tab(EnvironmentTab::Terminal);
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
        let ui = &mut self.environment_ui;
        let closed = ui.open_tabs.iter().position(|open| *open == tab).unwrap_or(0);
        ui.open_tabs.retain(|open| *open != tab);
        if ui.open_tabs.is_empty() {
            ui.open_tabs.push(EnvironmentTab::NewTab);
        }
        if ui.active_tab == tab {
            // The tab before it, or the one that took its place.
            ui.active_tab = ui.open_tabs.get(closed.saturating_sub(1)).copied().unwrap_or(EnvironmentTab::NewTab);
        }
        self.persist_environment_state();
    }

    /// What the panel's divider asks: a drag shows its width at once, and a settled one is saved.
    fn resize_environment(&mut self, change: WorkbenchResize) {
        match change {
            WorkbenchResize::Resizing(_) => {}
            WorkbenchResize::Live(width) => self.environment_ui.width = width as f32,
            WorkbenchResize::Commit(width) => {
                self.environment_ui.width = width as f32;
                self.persist_environment_state();
            }
        }
    }

    pub fn close_environment_panel(&mut self, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        self.environment_ui.tools_open = false;
        self.environment_ui.workbench.dismiss_menu();
        self.browser_hide_native_pages();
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
            self.environment_ui.files_index.clear();
            return;
        };
        let folder_changed = self.environment_ui.files_workspace_folder.as_deref() != Some(folder.as_path());
        self.environment_ui.files_workspace_folder = Some(folder.clone());
        self.environment_ui.files_list = list_workspace_files(&folder);
        // A failed scan keeps the last index, as the panel keeps `index.data` on a refresh error.
        if let Ok(index) = aiden_remote_host::workspace_files::list_workspace_files(&folder) {
            self.environment_ui.files_index = index.entries;
        }
        if folder_changed {
            self.environment_ui.files_expanded.clear();
            self.environment_ui.open_file = None;
            self.environment_ui.file_load_error = None;
            self.environment_ui.file_save_error = None;
            self.environment_ui.file_dirty = false;
            self.environment_ui.file_saved_notice = false;
            self.environment_ui.unsaved_nav_warning = false;
            self.update_file_nav_blocker(false);
            return;
        }
        if !self.environment_ui.file_dirty
            && let Some(selected) = self.environment_ui.open_file.clone()
            && let Ok(document) =
                aiden_remote_host::workspace_files::read_workspace_file(&folder, &selected, None, None)
        {
            let content = document.content;
            if self.environment_ui.file_load_error.is_some() || self.environment_ui.file_editor.text != content {
                self.environment_ui.file_editor = TextEdit::new(&content);
                self.environment_ui.file_load_error = None;
            }
            self.environment_ui.file_saved_content = content;
            self.environment_ui.file_version = document.version;
            self.environment_ui.file_save_error = None;
        }
    }

    /// `FilesPanel` `requestedPath`: a folder is revealed (ancestors and itself expanded, its row
    /// focused); anything else opens in the editor with its ancestors expanded (`chooseFile`).
    /// A path the index doesn't list may be newer than the index: refresh once first.
    pub fn reveal_workspace_path(&mut self, path: &str, tx: &mut Tx) {
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            return;
        }
        let find = |s: &Self| {
            s.environment_ui
                .files_index
                .iter()
                .find(|e| e.path == path)
                .map(|e| e.kind == aiden_remote_host::workspace_files::WorkspaceFileKind::Directory)
        };
        if find(self).is_none() {
            self.refresh_workspace_files();
        }
        expand_file_ancestors(path, &mut self.environment_ui.files_expanded);
        if find(self) == Some(true) {
            self.environment_ui.files_expanded.insert(path.to_owned());
            tx.focus(format!("file-row-{path}"), true);
        } else {
            self.open_workspace_file(path, tx);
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
        self.environment_ui.file_save_error = None;
        match aiden_remote_host::workspace_files::read_workspace_file(&folder, name, None, None) {
            Ok(document) => {
                self.environment_ui.file_editor = TextEdit::new(&document.content);
                self.environment_ui.file_saved_content = document.content;
                self.environment_ui.file_version = document.version;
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
        let written = aiden_remote_host::workspace_files::write_workspace_file_installing(
            &folder,
            &name,
            &self.environment_ui.file_editor.text,
            &self.environment_ui.file_version,
            None,
            None,
        );
        match written {
            Ok((document, _)) => {
                self.environment_ui.file_saved_content = document.content;
                self.environment_ui.file_version = document.version;
                self.environment_ui.file_load_error = None;
                self.environment_ui.file_save_error = None;
                self.environment_ui.file_dirty = false;
                self.environment_ui.file_saved_notice = true;
                self.environment_ui.unsaved_nav_warning = false;
                self.update_file_nav_blocker(false);
                if let Some(warning) = document.warning {
                    self.toast_now(crate::app::ToastKind::Warning, &warning, None);
                }
            }
            Err(error) => {
                self.environment_ui.file_saved_notice = false;
                self.environment_ui.file_save_error = Some(FileSaveError {
                    changed_on_disk: error.code
                        == aiden_remote_host::workspace_files::WorkspaceFileErrorCode::ChangedOnDisk,
                    message: error.message,
                    confirming_reload: false,
                });
            }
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
        // `gitApi.checkout` goes through the shared Git service, so its mutation epoch drops the
        // cached display reads (a raw `git` spawn would leave the old branch on screen).
        let git = crate::workspace_folder::shared_git_service(self);
        match git.checkout(&folder, branch, None) {
            Ok(()) => self.environment_ui.branch_picker_open = false,
            Err(error) => self.toast_error_now(&error.message, None),
        }
        if let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
            self.git_changed(&workspace_id);
        }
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
            let git = crate::workspace_folder::shared_git_service(self);
            if let Err(error) = git.checkout(&folder, &branch, None) {
                self.toast_error_now(&error.message, None);
            }
        }
        if let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
            self.git_changed(&workspace_id);
        }
        self.refresh_workspace_git_probe();
        self.sync();
    }

    /// Creates and checks out a new Git branch `name` in the active workspace's repository.
    /// `git:createWorktree` (`GitBranchPicker`'s "New isolated worktree…"): the branch name is
    /// validated at the boundary (`parseWorktreeCreateParams`) and the worktree goes through the
    /// managed-worktree application service, so it is registered, provisioned and owned like the
    /// composer's New worktree.
    /// Failures toast, as `GitBranchPicker`. `true` when it opened a chat whose message box takes
    /// the focus; while setup hooks run, that comes later ([`crate::git_review_ui::poll`]).
    pub fn create_worktree_from_branch(&mut self, name: &str, from: WorktreeForm) -> bool {
        if self.environment_ui.git_busy || self.environment_ui.git_probe.unborn {
            return false;
        }
        let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) else {
            return false;
        };
        let parsed = match aiden_worktrees::parse_worktree_create_params(Some(&workspace_id), Some(name)) {
            Ok(parsed) => parsed,
            Err(error) => {
                self.toast_error_now(&error, None);
                return false;
            }
        };
        // `createGitWorktree`'s refusals: work that leaving this checkout would interrupt or lose.
        let started = self.open_chat_id().map(str::to_owned);
        let blocked = if started.as_deref().is_some_and(|chat| self.turns.live.contains_key(chat)) {
            Some("Stop the current response before changing Git workspaces.")
        } else if self.environment_ui.file_dirty {
            Some("Save or discard the open file's edits before changing Git workspaces.")
        } else {
            None
        };
        if let Some(reason) = blocked {
            self.toast_error_now(reason, None);
            return false;
        }
        let result = crate::worktree_delete::create_managed_worktree(self, &parsed.workspace_id, &parsed.branch);
        match result {
            Ok(created) => {
                let id = created.workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let ready = ReadyWorktree { id, from, chat: started, draft_id: self.draft_id.clone() };
                match created.setup {
                    // `Creating workspace…` stays until the person's hooks have set it up.
                    Some(setup) => {
                        self.start_worktree_setup(parsed.workspace_id, setup, ready);
                        false
                    }
                    None => self.open_ready_worktree(ready),
                }
            }
            Err(error) => {
                self.toast_error_now(&error.message, None);
                false
            }
        }
    }

    /// What follows a worktree the branch menu or `/worktree` made (`createGitWorktree` after
    /// `gitApi.createWorktree`). `true` when the chat it opened takes the focus.
    pub(crate) fn open_ready_worktree(&mut self, ready: ReadyWorktree) -> bool {
        self.environment_ui.create_worktree_open = false;
        self.environment_ui.create_branch_open = false;
        self.environment_ui.branch_picker_open = false;
        self.environment_ui.branch_picker_programmatic = false;
        self.environment_ui.create_name_focused = false;
        self.environment_ui.branch_search = TextEdit::new("");
        self.environment_ui.new_branch_name = TextEdit::new("");
        self.reload_workspaces();
        if let Some(source) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
            self.git_changed(&source);
        }
        if self.workspace_by_id(&ready.id).is_none() {
            // Deleted while its setup hooks ran.
            self.refresh_workspace_git_probe();
            self.sync();
            return false;
        }
        let moved_on =
            self.open_chat_id() != ready.chat.as_deref() || (ready.chat.is_none() && self.draft_id != ready.draft_id);
        // A person who went to another chat meanwhile stays there. A started chat stays where it is
        // and a new one opens in the worktree; a new chat moves to the worktree itself
        // (`moveNewChatToWorkspace`).
        if !moved_on {
            if ready.chat.is_some() {
                self.new_chat(Some(&ready.id));
            } else {
                aiden_feature_composer::ComposerHost::select_workspace(self, &ready.id);
            }
        }
        if ready.from == WorktreeForm::Slash {
            self.toast_now(aiden_ui::toast::ToastKind::Success, "Isolated worktree created", None);
        }
        self.refresh_workspace_git_probe();
        self.sync();
        !moved_on && ready.chat.is_some() && ready.from == WorktreeForm::Menu
    }

    pub fn create_and_checkout_branch(&mut self, name: &str) {
        if self.environment_ui.git_busy || self.environment_ui.git_probe.unborn {
            return;
        }
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let Some(folder) = self.active_environment_folder() else {
            return;
        };
        // `gitApi.createBranch` through the shared Git service (validation, mutation epoch); a
        // failure is a toast, as `GitBranchPicker`'s `create` shows it.
        let git = crate::workspace_folder::shared_git_service(self);
        if let Err(error) = git.create_branch(&folder, trimmed, None) {
            self.toast_error_now(&error.message, None);
            if let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
                self.git_changed(&workspace_id);
            }
            return;
        }
        self.environment_ui.create_branch_open = false;
        self.environment_ui.create_worktree_open = false;
        self.environment_ui.branch_picker_open = false;
        self.environment_ui.branch_picker_programmatic = false;
        self.environment_ui.create_name_focused = false;
        self.environment_ui.branch_search = TextEdit::new("");
        self.environment_ui.new_branch_name = TextEdit::new("");
        if let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
            self.git_changed(&workspace_id);
        }
        self.refresh_workspace_git_probe();
        self.sync();
    }

    /// `GitBranchPicker`'s `backToList`: returns to the branch search list keeping the query, or
    /// closes the popover and restores focus to the composer if opened programmatically (`/worktree`).
    pub fn back_to_branch_list(&mut self, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        self.environment_ui.create_worktree_open = false;
        self.environment_ui.create_branch_open = false;
        self.environment_ui.create_name_focused = false;
        self.environment_ui.new_branch_name = TextEdit::new("");
        if self.environment_ui.branch_picker_programmatic {
            self.environment_ui.branch_picker_open = false;
            self.environment_ui.branch_picker_programmatic = false;
            self.environment_ui.branch_picker_from_composer = false;
            self.environment_ui.branch_search = TextEdit::new("");
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        } else {
            self.refresh_branch_worktrees();
            tx.focus(BRANCH_SEARCH_KEY, false);
        }
    }

    /// Closes the Environment branch picker and restores focus to its origin.
    pub fn close_branch_picker(&mut self, tx: &mut Tx) {
        if self.environment_ui.git_busy {
            return;
        }
        let programmatic = self.environment_ui.branch_picker_programmatic;
        let from_composer = self.environment_ui.branch_picker_from_composer;
        self.environment_ui.branch_picker_open = false;
        self.environment_ui.create_worktree_open = false;
        self.environment_ui.create_branch_open = false;
        self.environment_ui.branch_picker_programmatic = false;
        self.environment_ui.branch_picker_from_composer = false;
        self.environment_ui.create_name_focused = false;
        self.environment_ui.branch_search = TextEdit::new("");
        self.environment_ui.new_branch_name = TextEdit::new("");
        if programmatic {
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        } else if from_composer {
            tx.focus(crate::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY, true);
        } else {
            tx.focus(QV_ROW_BRANCH_KEY, true);
        }
    }

    /// Syncs `ShellUi::docked_right_panel` and `TopBarData` Git/access info.
    pub fn sync_environment_ui(&mut self) {
        self.sync_environment_navigation();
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
        if s.environment_ui.create_worktree_open || s.environment_ui.create_branch_open {
            s.back_to_branch_list(tx);
        } else {
            s.close_branch_picker(tx);
        }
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
    let on_top = |dialogs: Vec<El>| {
        dialogs.into_iter().map(|dialog| {
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .paint_order(crate::view::PORTAL_PAINT_ORDER)
                .child(dialog)
        })
    };
    match s.route() {
        Route::Home | Route::Chat { .. } => {}
        Route::Settings { .. } if s.settings_ui.section == aiden_settings_core::SettingsSection::Simulator => {
            return on_top(crate::devices::ssh_host_dialogs(s))
                .chain(on_top(aiden_feature_devices::simulator_dialogs(s)))
                .collect();
        }
        _ => return Vec::new(),
    }
    let cw = s.environment_container_width();
    let mode = s.environment_ui.surface_mode(cw);
    let mut out = vec![el().key(ENVIRONMENT_SURFACE_MODE_KEY).description(mode.as_str()).w(0.0).h(0.0)];
    if s.environment_ui.tools_open && (!s.environment_ui.is_docked(cw) || s.is_open_chat_design_mode_on()) {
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
    if s.environment_ui.tools_open && s.environment_ui.active_tab == EnvironmentTab::Devices {
        out.extend(on_top(crate::devices::viewer_dialogs(s)));
    }
    // NOTE R-git: Environment → Review's commit and push dialogs mount in their own top layer
    // in view.rs (Radix portals them above every panel; here the docked tools panel covered them).
    out
}

/// What an Environment strip tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StripTarget {
    Browser(String),
    Tool(EnvironmentTab),
    /// A device tab by its key, or the device picker.
    Device(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StripTab {
    key: String,
    /// What the wrapper's and the close button's keys end with.
    id: String,
    label: String,
    selected: bool,
    target: StripTarget,
}

/// The strip's tabs, in order: browser pages, then one per open tool and per open device.
fn strip_tabs(s: &App) -> Vec<StripTab> {
    let active = presented_environment_tab(s);
    let browser = s.visible_browser_state();
    let mut tabs: Vec<StripTab> = browser
        .tabs
        .iter()
        .map(|page| StripTab {
            key: crate::browser::strip_browser_tab_key(&page.id),
            id: page.id.clone(),
            label: if page.title.is_empty() { "New tab".to_owned() } else { page.title.clone() },
            selected: active == EnvironmentTab::Browser && browser.active_tab_id.as_deref() == Some(page.id.as_str()),
            target: StripTarget::Browser(page.id.clone()),
        })
        .collect();
    for &tab in &s.environment_ui.open_tabs {
        if tab == EnvironmentTab::Browser
            || !environment_tab_available(s, tab)
            || (tab == EnvironmentTab::NewTab && !browser.tabs.is_empty())
        {
            continue;
        }
        if tab == EnvironmentTab::Devices {
            tabs.extend(s.devices.strip_entries().into_iter().map(|entry| StripTab {
                key: entry.key.as_deref().map_or_else(|| TAB_DEVICES_KEY.to_owned(), device_strip_key),
                id: entry.key.clone().unwrap_or_else(|| tab.id().to_owned()),
                label: entry.label,
                selected: active == tab && entry.selected,
                target: StripTarget::Device(entry.key),
            }));
            continue;
        }
        tabs.push(StripTab {
            key: tab.tab_key().to_owned(),
            id: tab.id().to_owned(),
            label: tab.label().to_owned(),
            selected: active == tab,
            target: StripTarget::Tool(tab),
        });
    }
    tabs
}

/// The strip key of one device's tab.
pub fn device_strip_key(tab_key: &str) -> String {
    format!("{TAB_DEVICES_KEY}:{tab_key}")
}

/// The strip tab that is selected now.
pub fn selected_strip_key(s: &App) -> String {
    let selected = strip_tabs(s).into_iter().find(|tab| tab.selected).map(|tab| tab.key);
    selected.unwrap_or_else(|| s.environment_ui.active_tab.tab_key().to_owned())
}

fn select_strip_tab(s: &mut App, tab: &StripTab, tx: &mut Tx) {
    match &tab.target {
        StripTarget::Browser(id) => s.browser_select_strip_tab(id, true, tx),
        StripTarget::Tool(tool) => s.open_environment_tab(*tool, tx),
        StripTarget::Device(key) => s.select_device_tab(key.as_deref(), tx),
    }
}

/// `workspaceToolIcon`.
fn tool_icon(tab: EnvironmentTab) -> &'static rune::Icon {
    match tab {
        EnvironmentTab::NewTab => &lucide::PLUS,
        EnvironmentTab::Files => &lucide::FOLDER,
        EnvironmentTab::Review => &lucide::FILE_DIFF,
        EnvironmentTab::Browser => &lucide::GLOBE,
        EnvironmentTab::Context => &lucide::APP_WINDOW,
        EnvironmentTab::Terminal => &lucide::TERMINAL,
        EnvironmentTab::Subagents => &lucide::BOT,
        EnvironmentTab::Artifacts => &lucide::LAYERS,
        EnvironmentTab::Devices => &lucide::SMARTPHONE,
    }
}

/// `tab` as the workbench strip draws it.
fn workbench_tab(s: &App, tab: &StripTab, p: &Pal, t: &Type) -> WorkbenchTab {
    let (wrap, close, kind) = match &tab.target {
        StripTarget::Browser(_) => ("env-browser-wrap", "env-browser-close", EnvironmentTab::Browser),
        StripTarget::Tool(tool) => ("env-tab-wrap", "env-close", *tool),
        StripTarget::Device(_) => ("env-tab-wrap", "env-close", EnvironmentTab::Devices),
    };
    let mut out = WorkbenchTab::new(&tab.key, kind.id(), &tab.label, tab.selected);
    out.keys = Some([tab.key.clone(), format!("{wrap}-{}", tab.id), format!("{close}-{}", tab.id)]);
    out.icon = Some(tool_icon(kind));
    out.closable = kind != EnvironmentTab::NewTab;
    let StripTarget::Device(Some(device)) = &tab.target else { return out };
    out.renameable = true;
    out.title = Some(format!("{} \u{2014} double-click to rename", tab.label));
    if s.devices.tab_rename.as_ref() == Some(device) {
        out.editor = Some(device_tab_rename_field(s, p, t));
    }
    let device = device.clone();
    out.wrap = Some(Box::new(move |button| {
        button.on_secondary_press(move |s: &mut App, _, _| s.devices.tab_menu = Some((device.clone(), None)))
    }));
    out
}

/// The open device tab menu. The tab list scrolls and clips what it holds, so the panel draws it.
fn open_device_tab_menu(s: &App, p: &Pal, t: &Type) -> Option<El> {
    let (device, highlighted) = s.devices.tab_menu.as_ref()?;
    let tabs = strip_tabs(s);
    let tab = tabs.iter().find(|tab| matches!(&tab.target, StripTarget::Device(Some(key)) if key == device))?;
    Some(device_tab_menu(s, tab, device, *highlighted, p, t))
}

/// The strip tab with element key `key`.
fn strip_tab_by_key(s: &App, key: &str) -> Option<StripTab> {
    strip_tabs(s).into_iter().find(|tab| tab.key == key)
}

/// Closes a strip tab and puts focus on the one now selected (`focusStripTabNextFrame`).
fn close_strip_tab(s: &mut App, key: &str, tx: &mut Tx) {
    let Some(tab) = strip_tab_by_key(s, key) else { return };
    match &tab.target {
        StripTarget::Browser(id) => s.browser_close_strip_tab(id),
        StripTarget::Tool(tool) => s.close_environment_tab(*tool),
        StripTarget::Device(key) => s.close_device_tab(key.as_deref(), tx),
    }
    tx.focus(selected_strip_key(s), tx.focus_visible());
}

/// The worktree form's submit: the new chat it opens takes focus in its message box
/// (`requestChatDraftComposerFocus`).
fn create_worktree_and_focus(s: &mut App, name: &str, tx: &mut Tx) {
    if s.create_worktree_from_branch(name, WorktreeForm::Menu) {
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
}

/// The inline name field of a device tab (`DeviceTabRenameInput`). Enter or blur saves; Escape keeps
/// the old name.
fn device_tab_rename_field(s: &App, p: &Pal, t: &Type) -> El {
    let field = aiden_ui::components::field::input_submitting::<App>(
        crate::devices::DEVICE_TAB_RENAME_KEY,
        "Device tab name",
        &s.devices.tab_rename_input,
        |s| &mut s.devices.tab_rename_input,
        "",
        (false, false),
        aiden_ui::components::field::Focus {
            focused: true,
            set: |s: &mut App, focused| {
                if !focused {
                    s.devices.commit_tab_rename();
                }
            },
        },
        Some(|s: &mut App, tx: &mut Tx| {
            s.devices.commit_tab_rename();
            tx.focus(selected_strip_key(s), false);
        }),
        p,
        t,
    );
    row().w(128.0).h(26.0).items_center().child(field).on_key(|s: &mut App, ev, tx| {
        if ev.key != Key::Escape {
            return false;
        }
        s.devices.tab_rename = None;
        tx.focus(selected_strip_key(s), false);
        true
    })
}

/// Rename, float and close, on a device tab's right-click (`DeviceTabContextMenu`).
fn device_tab_menu(s: &App, tab: &StripTab, key: &str, highlighted: Option<usize>, p: &Pal, t: &Type) -> El {
    use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
    let (_, _, motion) = crate::hosts::kit(s);
    let floating = s.devices.ui.floating_session.is_some()
        && s.devices.ui.floating_session == aiden_devices::client::parse_device_tab_key(key);
    let entries = [
        MenuEntry::item(MenuItem::new("rename", "Rename")),
        MenuEntry::item(MenuItem::new("float", "Float over chat").disabled(floating)),
        MenuEntry::Separator,
        MenuEntry::item(MenuItem::new("close", "Close tab")),
    ];
    let key = key.to_owned();
    let handlers = MenuHandlers {
        select: Rc::new(move |s: &mut App, id: &str, tx: &mut Tx| {
            s.devices.tab_menu = None;
            match id {
                "rename" => s.devices.begin_tab_rename(&key, tx),
                "float" => s.float_device_tab(&key, tx),
                _ => s.close_device_tab(Some(&key), tx),
            }
        }),
        highlight: Rc::new(|s: &mut App, row| {
            if let Some((_, highlighted)) = &mut s.devices.tab_menu {
                *highlighted = row;
            }
        }),
        dismiss: Box::new(|s: &mut App, _tx| s.devices.tab_menu = None),
    };
    menu::<App>("device-tab-menu", &tab.key, &entries, highlighted, handlers, &motion, p, t)
}

fn launcher_view(s: &App, p: &Pal, t: &Type, reduced: bool) -> El {
    let tool_btn = |key: &'static str, name: &'static str, glyph: &'static rune::Icon, tab: EnvironmentTab| {
        Button::new(key, name)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .reduced(reduced)
            .on_press(move |s: &mut App, tx| {
                // "+ → Device" opens the device picker; choosing a device there adds its tab.
                if tab == EnvironmentTab::Devices {
                    s.devices.open_picker();
                }
                s.open_environment_tab(tab, tx);
            })
            .build(p, t)
    };
    let url_input = text_input(&s.browser.launcher_url, t.small)
        .key(crate::browser::LAUNCHER_URL_KEY)
        .role("textbox")
        .label("Open a URL")
        .single_line()
        .placeholder("Open a URL", p.text3)
        .caret(p.text, p.list_selection)
        .w_full()
        .h(32.0)
        .px(10.0)
        .py(7.0)
        .radius(RADII.control)
        .fill(p.input)
        .border(1.0, p.border_field)
        .color(p.text)
        .on_edit(|s: &mut App| &mut s.browser.launcher_url)
        .on_submit(|s: &mut App, tx| s.browser_open_from_launcher(tx));
    let mut panel = col()
        .key("environment-new-tab-panel")
        .role("tabpanel")
        .label("New tab")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .gap(12.0)
        .child(url_input);
    if let Some(err) = &s.browser.launcher_error {
        panel = panel.child(
            text(err.clone()).key("environment-launcher-alert").role("alert").font(t.small).color(p.status[1].ink),
        );
    }
    let mut tools = vec![
        tool_btn("env-launch-files", "Files", &lucide::FOLDER, EnvironmentTab::Files),
        tool_btn("env-launch-browser", "Browser", &lucide::GLOBE, EnvironmentTab::Browser),
        tool_btn("env-launch-context", "Context", &lucide::APP_WINDOW, EnvironmentTab::Context),
        tool_btn("env-launch-terminal", "Terminal", &lucide::TERMINAL, EnvironmentTab::Terminal),
    ];
    if s.artifacts_tab.launcher_offers_artifacts() {
        tools.push(tool_btn("env-launch-artifacts", "Artifacts", &lucide::LAYERS, EnvironmentTab::Artifacts));
    }
    if s.devices.devices_enabled() {
        tools.push(tool_btn("env-launch-devices", "Device", &lucide::SMARTPHONE, EnvironmentTab::Devices));
    }
    // Lay out tools in balanced rows of up to 3 so 6 tools form a 3×2 grid instead of 5 + 1 orphan.
    let mut tool_grid = col().w_full().gap(8.0);
    let mut iter = tools.into_iter();
    loop {
        let mut r = row().w_full().gap(8.0);
        let mut count = 0;
        for btn in iter.by_ref().take(3) {
            r = r.child(btn);
            count += 1;
        }
        if count == 0 {
            break;
        }
        tool_grid = tool_grid.child(r);
    }
    panel.child(text("Open a tool").font(t.small_strong).color(p.text2)).child(tool_grid)
}

/// The tab the panel shows: a stored one whose capability is off gives way to the last tab that is
/// available, or the launcher, and stays stored.
pub fn presented_environment_tab(s: &App) -> EnvironmentTab {
    let ui = &s.environment_ui;
    if environment_tab_available(s, ui.active_tab) {
        return ui.active_tab;
    }
    ui.open_tabs.iter().rev().copied().find(|tab| environment_tab_available(s, *tab)).unwrap_or_default()
}

/// `availableEnvironmentPanelTabs(subagentsEnabled)` membership.
fn environment_tab_available(s: &App, tab: EnvironmentTab) -> bool {
    use aiden_shell_core::environment_panel::{
        EnvironmentPanelTab, normalize_environment_panel_tab, parse_environment_panel_tab,
    };
    parse_environment_panel_tab(Some(tab.id())).is_none_or(|panel_tab| {
        normalize_environment_panel_tab(
            panel_tab,
            s.subagents_enabled(),
            s.devices.devices_enabled(),
            EnvironmentPanelTab::Review,
        ) == panel_tab
    })
}

fn tools_surface(s: &App, vw: f32, docked: bool) -> El {
    let (p, t, m) = kit(s);
    let active = presented_environment_tab(s);
    let state = if s.environment_ui.tools_inert(vw) { WorkbenchState::Covered } else { WorkbenchState::Open };
    let trailing_clearance = if docked {
        aiden_shell::look::window_controls_inset(s.window_chrome, s.shell_cores.window.full_screen)
    } else {
        0.0
    };
    let shortcut = s.bindings().get(aiden_keymap::CommandId::EnvironmentToggle).map(str::to_owned);
    let keyboard = aiden_keymap::accelerator::KeyboardPlatform::from_host(s.env.platform);
    let mut keys = StripKeys::new("environment");
    keys.header = TOOLS_HEADER_KEY.to_owned();
    keys.tablist = "environment-views-tablist".to_owned();
    keys.menu_button = crate::browser::OPEN_TABS_BTN_KEY.to_owned();
    keys.menu = crate::browser::OPEN_TABS_MENU_KEY.to_owned();
    keys.new_tab = "env-new-tab-btn".to_owned();
    keys.close = CLOSE_ENV_KEY.to_owned();
    let open_launcher: aiden_shell::workbench::PressHandler<App> =
        Rc::new(|s, tx| s.open_environment_tab(EnvironmentTab::NewTab, tx));
    let strip = WorkbenchStrip {
        tabs: strip_tabs(s).iter().map(|tab| workbench_tab(s, tab, &p, &t)).collect(),
        prefix: "environment".to_owned(),
        keys,
        label: "Environment views".to_owned(),
        busy: s.environment_ui.git_busy,
        on_select: Rc::new(|s: &mut App, key: &str, tx: &mut Tx| {
            if let Some(tab) = strip_tab_by_key(s, key) {
                select_strip_tab(s, &tab, tx);
            }
        }),
        on_close_tab: Rc::new(|s: &mut App, key: &str, tx: &mut Tx| close_strip_tab(s, key, tx)),
        on_rename: Rc::new(|s: &mut App, key: &str, tx: &mut Tx| {
            if let Some(StripTab { target: StripTarget::Device(Some(device)), .. }) = strip_tab_by_key(s, key) {
                s.devices.begin_tab_rename(&device, tx);
            }
        }),
        new_tab: Some(("New workspace tab".to_owned(), open_launcher)),
        tab_menu: true,
        close_label: "Close environment panel".to_owned(),
        close_title: "Close workspace panel".to_owned(),
        shortcut: (
            aiden_keymap::accelerator::pretty_accelerator_for_platform(shortcut.as_deref(), keyboard),
            aiden_keymap::accelerator::aria_key_shortcut_for_platform(shortcut.as_deref(), keyboard),
        ),
        on_close: Rc::new(|s: &mut App, tx: &mut Tx| s.close_environment_panel(tx)),
        trailing_clearance,
    };
    let standby = s.subagents_enabled() && active != EnvironmentTab::Subagents;
    let body = environment_view(s, active, &p, &t, m.reduced).grow(1.0).min_h(0.0);
    let mut view = col().key("environment-panel-content").w_full().grow(1.0).min_h(0.0).child(body);
    if standby {
        view = view.child(crate::subagents_ui::subagents_panel_standby());
    }
    let panel = WorkbenchPanel {
        key: TOOLS_SURFACE_KEY.to_owned(),
        resize_key: ENVIRONMENT_RESIZE_KEY.to_owned(),
        label: "Environment work surface".to_owned(),
        resize_label: "Resize environment panel".to_owned(),
        state,
        preferred_width: f64::from(s.environment_ui.width),
        container_width: f64::from(vw),
        floating: !docked,
        bounds: environment_layout::ENVIRONMENT_PANEL_WIDTH_BOUNDS,
        on_resize: Rc::new(|s: &mut App, change| s.resize_environment(change)),
        strip,
        notice: None,
        view: WorkbenchView { id: active.id().to_owned(), label: None, draw: Box::new(move |_| view) },
    };
    let look = WorkbenchLook {
        ui: |s: &mut App| &mut s.environment_ui.workbench,
        drag: |s| &mut s.environment_ui.workbench.drag,
        state: &s.environment_ui.workbench,
        m: &m,
        p: &p,
        t: &t,
    };
    workbench_panel(panel, &look).children(open_device_tab_menu(s, &p, &t)).on_key(|s: &mut App, ev, tx| {
        if ev.key == Key::Escape {
            s.close_environment_panel(tx);
            return true;
        }
        false
    })
}

/// The selected tab's view; only it is built.
fn environment_view(s: &App, active: EnvironmentTab, p: &Pal, t: &Type, reduced: bool) -> El {
    let tabpanel = |key: &'static str| col().key(key).w_full().grow(1.0).min_h(0.0);
    match active {
        EnvironmentTab::NewTab => launcher_view(s, p, t, reduced),
        EnvironmentTab::Files => files_tab_body(s),
        EnvironmentTab::Review => review_tab_body(s),
        EnvironmentTab::Browser => tabpanel("environment-browser-panel").child(aiden_feature_browser::browser_panel(s)),
        EnvironmentTab::Context => context_tab_body(s, p, t),
        EnvironmentTab::Terminal => tabpanel("environment-terminal-panel")
            .children(crate::terminal::side_drawer(s).into_iter().collect::<Vec<_>>()),
        EnvironmentTab::Subagents => crate::subagents_ui::subagents_panel(s),
        EnvironmentTab::Artifacts => crate::artifacts_ui::artifacts_panel(s),
        EnvironmentTab::Devices => crate::devices::devices_tab_view(s),
    }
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

    for entry in visible_file_entries(&s.environment_ui.files_index, &s.environment_ui.files_expanded) {
        use aiden_remote_host::workspace_files::WorkspaceFileKind;
        let path = entry.path.clone();
        let directory = entry.kind == WorkspaceFileKind::Directory;
        let expanded = directory && s.environment_ui.files_expanded.contains(&entry.path);
        let selected = s.environment_ui.open_file.as_deref() == Some(entry.path.as_str());
        let icon = if directory {
            if expanded { &lucide::FOLDER_OPEN } else { &lucide::FOLDER }
        } else if entry.symbolic {
            &lucide::LINK_2
        } else {
            &lucide::FILE
        };
        let chevron =
            el().w(16.0).h(16.0).items_center().justify_center().a11y_hidden().children(directory.then(|| {
                rune::icon(if expanded { &lucide::CHEVRON_DOWN } else { &lucide::CHEVRON_RIGHT }, 12.0).color(p.text3)
            }));
        let mut row_el = row()
            .key(format!("file-row-{}", entry.path))
            .role("button")
            .label(entry.name.clone())
            .focusable(true)
            .w_full()
            .h(28.0)
            .items_center()
            .gap(4.0)
            .pr(6.0)
            .pl(4.0 + entry.depth as f32 * 12.0)
            .radius(RADII.control)
            .fill(if selected { p.list_selection } else { rune::Color::TRANSPARENT })
            .child(chevron)
            .child(rune::icon(icon, 14.0).color(p.text3).a11y_hidden())
            .child(text(entry.name.clone()).font(t.small).color(if selected { p.text } else { p.text2 }).truncate());
        if directory {
            row_el = row_el.expanded(expanded).on_press(move |s: &mut App| {
                if !s.environment_ui.files_expanded.remove(&path) {
                    s.environment_ui.files_expanded.insert(path.clone());
                }
            });
        } else if entry.kind == WorkspaceFileKind::Symlink {
            row_el = row_el.disabled(true).opacity(0.45);
        } else {
            row_el = row_el.on_press(move |s: &mut App, tx: &mut Tx| {
                expand_file_ancestors(&path, &mut s.environment_ui.files_expanded);
                s.open_workspace_file(&path, tx);
            });
        }
        tree = tree.child(row_el);
    }

    let mut editor_pane =
        col().key("environment-files-editor-pane").grow(1.0).min_w(0.0).h_full().padding(12.0).gap(8.0);
    if let Some(open_name) = &s.environment_ui.open_file {
        // NOTE O-browser12: files-panel.tsx "Open in Browser" (HTML and PDF): the person's
        // `open_file` of the saved file through the browser file service.
        let lower = open_name.to_ascii_lowercase();
        let open_in_browser = [".htm", ".html", ".pdf"].iter().any(|ext| lower.ends_with(ext)).then(|| {
            let path = open_name.clone();
            Button::<App>::new(FILE_OPEN_IN_BROWSER_KEY, "Open in Browser")
                .variant(Variant::Bar)
                .size(Size::Small)
                .icon(&lucide::GLOBE)
                .icon_only()
                .reduced(m.reduced)
                .on_press(move |s: &mut App, tx| {
                    let ws = s.active_browser_workspace_id();
                    let chat = s.active_browser_chat_id();
                    if let Err(err) = s.preview_workspace_file(&ws, &path, chat.as_deref(), tx) {
                        let message =
                            if err.is_empty() { "Could not open this file in Browser.".to_owned() } else { err };
                        s.toast_error_now(&message, None);
                    }
                })
                .build(&p, &t)
                .description(if s.environment_ui.file_dirty {
                    "Open the saved file in Browser"
                } else {
                    "Open in Browser"
                })
        });
        if let Some(error) = &s.environment_ui.file_load_error {
            let retry_name = open_name.clone();
            let presentation = aiden_feature_bots::bot_panel::workspace_file_open_error_presentation(error);
            editor_pane = editor_pane
                .child(text("File unavailable").font(t.small_strong).color(p.text))
                .child(text(error.clone()).key("env-file-open-error").font(t.small).color(p.text2).wrap())
                .children(presentation.guidance.map(|guidance| text(guidance).font(t.small).color(p.text3).wrap()));
            if presentation.retryable {
                editor_pane = editor_pane.child(
                    Button::<App>::new("env-file-retry", "Try again")
                        .size(Size::Small)
                        .reduced(m.reduced)
                        .on_press(move |s: &mut App, tx| s.open_workspace_file(&retry_name, tx))
                        .build(&p, &t),
                );
            }
            editor_pane = editor_pane.children(open_in_browser);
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
            editor_pane =
                editor_pane.child(editor).child(row().items_center().gap(8.0).child(save).children(open_in_browser));
            if let Some(error) = &s.environment_ui.file_save_error {
                editor_pane = editor_pane.child(file_save_error(error, open_name, m.reduced, &p, &t));
            }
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

/// The failed save: Retry, or for a file that changed on disk Reload, which asks before it drops
/// the edits.
fn file_save_error(error: &FileSaveError, name: &str, reduced: bool, p: &Pal, t: &Type) -> El {
    let button = |key: &str, label: &str| {
        Button::<App>::new(key, label).variant(Variant::Transparent).size(Size::Small).reduced(reduced)
    };
    let message = if error.confirming_reload {
        "Reload from disk? Reloading replaces the unsaved editor contents with the current file on disk.".to_owned()
    } else {
        error.message.clone()
    };
    let confirming = |confirming: bool| {
        move |s: &mut App, _: &mut Tx| {
            if let Some(error) = &mut s.environment_ui.file_save_error {
                error.confirming_reload = confirming;
            }
        }
    };
    let actions = if !error.changed_on_disk {
        vec![button("env-file-save-retry", "Retry").on_press(|s: &mut App, _| s.save_open_workspace_file())]
    } else if error.confirming_reload {
        let name = name.to_owned();
        vec![
            button("env-file-reload-cancel", "Cancel").on_press(confirming(false)),
            button("env-file-reload-confirm", "Reload file")
                .on_press(move |s: &mut App, tx| s.open_workspace_file(&name, tx)),
        ]
    } else {
        vec![button("env-file-reload", "Reload").on_press(confirming(true))]
    };
    row()
        .key("env-file-save-error")
        .role("alert")
        .label(message.clone())
        .items_center()
        .gap(8.0)
        .child(text(message).font(t.small).color(p.support[1].fill).wrap().grow(1.0).min_w(0.0))
        .children(actions.into_iter().map(|action| action.build(p, t)))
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
        .variant(if sub == ReviewSubtab::Changes { Variant::Filled } else { Variant::Bar })
        .size(Size::Small)
        .on_press(|s: &mut App, _| s.set_review_mode(ReviewSubtab::Changes))
        .build(&p, &t)
        .role("tab")
        .focus_selected(sub == ReviewSubtab::Changes);
    let compare = Button::<App>::new("review-subtab-compare", "Compare")
        .variant(if sub == ReviewSubtab::Compare { Variant::Filled } else { Variant::Bar })
        .size(Size::Small)
        .on_press(|s: &mut App, _| s.set_review_mode(ReviewSubtab::Compare))
        .build(&p, &t)
        .role("tab")
        .focus_selected(sub == ReviewSubtab::Compare);
    col()
        .key("environment-review-panel")
        .role("tabpanel")
        .label(if sub == ReviewSubtab::Compare { "Compare" } else { "Changes" })
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .padding(12.0)
        .child(row().role("tablist").label("Review mode").gap(4.0).child(changes).child(compare))
        // NOTE D-gitmut: the reviewed change list, frozen diffs and Compare rendering
        // (`review-panel.tsx`).
        .child(crate::git_review_ui::review_body(s))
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
                    if s.environment_ui.create_worktree_open || s.environment_ui.create_branch_open {
                        s.back_to_branch_list(tx);
                    } else {
                        s.close_branch_picker(tx);
                    }
                    return true;
                }
                s.close_quick_view(tx);
                return true;
            }
            false
        });
    panel = panel.child(crate::quick_view::cards(s, cx));
    panel
}

fn branch_picker_popover(s: &App) -> El {
    let (p, t, m) = kit(s);
    let query = s.environment_ui.branch_search.text.trim().to_owned();
    let probe = &s.environment_ui.git_probe;
    let branches = &probe.branches;
    let unborn = probe.unborn;
    let busy = s.environment_ui.git_busy;
    let unavailable = busy;
    let current = if probe.detached { "Detached HEAD" } else { probe.branch.as_deref().unwrap_or("HEAD") };
    let matching: Vec<String> = branches
        .iter()
        .filter(|b| query.is_empty() || b.to_lowercase().contains(&query.to_lowercase()))
        .cloned()
        .collect();
    let exact_exists = branches.iter().any(|b| b == &query);
    let show_create = !query.is_empty() && !exact_exists;

    let programmatic = s.environment_ui.branch_picker_programmatic;
    let from_composer = s.environment_ui.branch_picker_from_composer || programmatic;
    // `CustomDropdownMenuContent align="start"` (`sideOffset` 6): below its trigger, left edges
    // aligned, flipping above when there is no room. The Environment card's branch row is the
    // overview trigger; on a started chat, clicking the composer branch chip or running `/worktree`
    // opens React's composer `GitBranchPicker`, anchored to that chip above the composer bar.
    let anchor = if from_composer {
        if crate::workspace_folder::started_chat_branch_chip_shown(s) {
            Some((crate::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY, rune::Side::Top))
        } else {
            Some((aiden_feature_composer::COMPOSER_KEY, rune::Side::Top))
        }
    } else if crate::quick_view::branch_row_shown(s) {
        Some((QV_ROW_BRANCH_KEY, rune::Side::Bottom))
    } else {
        None
    };
    let mut content = col().key("branch-picker-popover").role("dialog").label("Switch branch");
    content = match anchor {
        Some((key, side)) => content.anchored(key, side, rune::Align::Start, 6.0),
        // Opened while its row is not drawn (the card collapsed or Quick View closed under it):
        // the top-right corner of the chat column, beside a docked Environment panel.
        None => {
            let cw = s.environment_container_width();
            let right_offset = if s.environment_ui.is_docked(cw) {
                resolve_panel_layout(s.environment_ui.width, cw).width + SURFACE_GAP + 16.0
            } else {
                16.0
            };
            content.pin(None, Some(HEADER_BAND + 64.0), Some(right_offset), None)
        }
    };
    let mut content =
        content.w(288.0).radius(RADII.popover).fill(p.popover).paint_order(70).on_key_preview(|s: &mut App, ev, tx| {
            if ev.key == Key::Escape {
                if s.environment_ui.create_worktree_open || s.environment_ui.create_branch_open {
                    s.back_to_branch_list(tx);
                } else {
                    s.close_branch_picker(tx);
                }
                return true;
            }
            false
        });
    for shadow in p.elevation.popover.iter().map(aiden_ui::pal::to_shadow) {
        content = content.box_shadow(shadow);
    }

    if s.environment_ui.create_worktree_open || s.environment_ui.create_branch_open {
        let is_worktree = s.environment_ui.create_worktree_open;
        let input_key = if is_worktree { NEW_WORKTREE_NAME_KEY } else { NEW_BRANCH_NAME_KEY };
        let title = if is_worktree {
            format!("Isolated worktree from {current}")
        } else {
            format!("New branch from {current}")
        };
        // `worktreeDescription`: the Environment overview's, or chat-pane's for the composer
        // picker a started chat's branch chip or `/worktree` opens.
        let description = if from_composer {
            "Creates a separate workspace and opens a new chat. This conversation stays here."
        } else {
            "Creates a separate workspace and keeps this checkout unchanged."
        };
        let name_empty = s.environment_ui.new_branch_name.text.trim().is_empty();
        let submit_disabled = busy || name_empty || unborn;
        let submit_label = if busy {
            if is_worktree { "Creating workspace\u{2026}" } else { "Creating branch\u{2026}" }
        } else if is_worktree {
            "Create workspace"
        } else {
            "Create"
        };
        let fill = if s.environment_ui.create_name_focused { p.control } else { p.input };
        let mut field = text_input(&s.environment_ui.new_branch_name, t.regular)
            .key(input_key)
            .role("textbox")
            .label("New branch name")
            .single_line()
            .placeholder("feature/my-branch", p.text2)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .no_focus_ring()
            .on_focus_change(|s: &mut App, on: bool, _| s.environment_ui.create_name_focused = on)
            .on_edit(|s: &mut App| &mut s.environment_ui.new_branch_name)
            .on_key(|s: &mut App, ev, tx| {
                if ev.key == Key::Escape && !s.environment_ui.git_busy {
                    s.back_to_branch_list(tx);
                    return true;
                }
                false
            })
            .autofocus();
        if !busy {
            field = field.on_submit(move |s: &mut App, tx| {
                if s.environment_ui.git_busy || s.environment_ui.git_probe.unborn {
                    return;
                }
                let name = s.environment_ui.new_branch_name.text.clone();
                if name.trim().is_empty() {
                    return;
                }
                if is_worktree {
                    create_worktree_and_focus(s, &name, tx);
                } else {
                    s.create_and_checkout_branch(&name);
                }
            });
        }
        let mut input_shell = row()
            .key(format!("{input_key}-shell"))
            .w_full()
            .items_center()
            .h(32.0)
            .px(12.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .hover_border(aiden_ui::components::field::hover_border(&p))
            .fill(fill)
            .child(field);
        if busy {
            input_shell = input_shell.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
        }
        let mut form =
            col().w_full().padding(12.0).gap(8.0).child(text(title).font(t.small).color(p.text3).wrap().w_full());
        if is_worktree {
            form = form.child(text(description).font(t.small).color(p.text2).wrap().w_full());
        }
        form = form.child(input_shell).child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    Button::new(WORKTREE_CANCEL_KEY, "Cancel")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(busy)
                        .reduced(m.reduced)
                        .on_press(|s: &mut App, tx| s.back_to_branch_list(tx))
                        .build(&p, &t),
                )
                .child(
                    Button::new(WORKTREE_CREATE_KEY, submit_label)
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .disabled(submit_disabled)
                        .reduced(m.reduced)
                        .on_press(move |s: &mut App, tx| {
                            let name = s.environment_ui.new_branch_name.text.clone();
                            if is_worktree {
                                create_worktree_and_focus(s, &name, tx);
                            } else {
                                s.create_and_checkout_branch(&name);
                            }
                        })
                        .build(&p, &t),
                ),
        );
        content = content.child(form);
    } else {
        let search_query = query.clone();
        let search = text_input(&s.environment_ui.branch_search, t.regular)
            .key(BRANCH_SEARCH_KEY)
            .label("Search branches")
            .placeholder("Search branches", p.text3)
            .single_line()
            .color(p.text)
            .padding(8.0)
            .radius(RADII.control)
            .fill(p.control)
            .on_edit(|s: &mut App| &mut s.environment_ui.branch_search)
            .on_key(|s: &mut App, ev, tx| {
                if ev.key == Key::Escape && !s.environment_ui.git_busy {
                    s.close_branch_picker(tx);
                    return true;
                }
                false
            })
            .on_submit(move |s: &mut App, tx| {
                if show_create && !s.environment_ui.git_busy && !s.environment_ui.git_probe.unborn {
                    s.environment_ui.create_branch_open = true;
                    s.environment_ui.new_branch_name = TextEdit::new(&search_query);
                    tx.focus(NEW_BRANCH_NAME_KEY, false);
                }
            })
            .autofocus();
        let current_summary = probe.current_summary();
        let mut list = col().role("listbox").label("Branches").gap(2.0);
        let option_row = |key: String, label: String| {
            row().key(key).role("option").label(label).items_center().gap(8.0).px(8.0).py(6.0).radius(RADII.control)
        };
        let branch_icon = || rune::icon(&lucide::GIT_BRANCH, 16.0).color(p.text3).a11y_hidden();
        let list_has_no_branch_match = matching.is_empty();
        for b in matching {
            let branch = b.clone();
            let is_active = b == current;
            // `branchWorktrees.get(name)`: a branch checked out in another worktree can't be switched to.
            let other_worktree = s
                .environment_ui
                .branch_worktrees
                .iter()
                .find(|(name, _)| name == &b)
                .map(|(_, path)| path.split('/').rfind(|part| !part.is_empty()).unwrap_or_default().to_owned());
            let caption = if let Some(folder) = &other_worktree {
                Some(format!("Checked out in {folder}"))
            } else if is_active && current_summary.is_some() {
                current_summary.clone()
            } else if unborn && is_active {
                Some("Create the first commit to continue".to_owned())
            } else if probe.default_branch.as_deref() == Some(b.as_str()) {
                Some("Default branch".to_owned())
            } else {
                None
            };
            let mut label_col =
                col().min_w(0.0).grow(1.0).child(text(b.clone()).font(t.small_strong).color(p.text).truncate());
            if let Some(caption) = caption {
                label_col = label_col.child(text(caption).font(t.small).color(p.text3).truncate());
            }
            let mut option = option_row(format!("branch-option-{b}"), b).child(branch_icon()).child(label_col);
            if is_active {
                option = option.child(rune::icon(&lucide::CHECK, 16.0).color(p.accent_text).a11y_hidden());
            }
            option = if unavailable || other_worktree.is_some() {
                option.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY)
            } else {
                option.hover_fill(p.list_selection).on_press(move |s: &mut App| s.checkout_branch(&branch))
            };
            list = list.child(option);
        }
        // `Remote tracking refs`: listed for reference, switching needs a local branch first.
        if !probe.remote_branches.is_empty() {
            list = list.child(
                text("Remote tracking refs").font(t.small_strong).color(p.text3).px(8.0).pt(8.0).pb(4.0).a11y_hidden(),
            );
            let lowered = query.to_lowercase();
            for name in probe.remote_branches.iter().filter(|n| format!("remote {n}").to_lowercase().contains(&lowered))
            {
                list = list.child(
                    option_row(format!("branch-option-remote-{name}"), name.clone())
                        .disabled(true)
                        .opacity(aiden_ui::components::DISABLED_OPACITY)
                        .child(branch_icon())
                        .child(
                            col()
                                .min_w(0.0)
                                .grow(1.0)
                                .child(text(name.clone()).font(t.small_strong).color(p.text).truncate())
                                .child(text("Create a local branch to switch").font(t.small).color(p.text3).truncate()),
                        ),
                );
            }
        }
        // `<CommandSeparator alwaysRender />`.
        list = list.child(el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator));
        // The create item is always offered (`forceMount`): it names the typed branch when the
        // query matches none, else it opens the form empty.
        let create_disabled = unavailable || unborn;
        {
            let label = if show_create {
                format!("Create branch \u{201c}{query}\u{201d}\u{2026}")
            } else {
                "Create and checkout new branch\u{2026}".to_owned()
            };
            let q = if show_create { query.clone() } else { String::new() };
            let mut item = option_row("branch-option-create".to_owned(), label.clone())
                .child(rune::icon(&lucide::PLUS, 16.0).color(p.text2).a11y_hidden())
                .child(text(label).font(t.small_strong).color(p.text2).truncate());
            if create_disabled {
                item = item.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
            } else {
                // cmdk selects the first enabled item: with no branch matching the query, that is this one.
                if show_create && list_has_no_branch_match {
                    item = item.fill(p.list_selection);
                }
                item = item.hover_fill(p.list_selection).on_press(move |s: &mut App, tx: &mut Tx| {
                    s.environment_ui.create_branch_open = true;
                    s.environment_ui.new_branch_name = TextEdit::new(&q);
                    tx.focus(NEW_BRANCH_NAME_KEY, false);
                });
            }
            list = list.child(item);
        }
        // `GitBranchPicker`'s "New isolated worktree…" (`git:createWorktree`).
        {
            // React's label never interpolates the query; the query only seeds the new name.
            let label = "New isolated worktree\u{2026}".to_owned();
            let q = query.clone();
            let mut item = row()
                .key("branch-option-create-worktree")
                .role("option")
                .label(label.clone())
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.control)
                .child(rune::icon(&lucide::FOLDER_GIT_2, 16.0).color(p.text2))
                .child(text(label).font(t.small_strong).color(p.text2).truncate());
            if create_disabled {
                item = item.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
            } else {
                item = item.hover_fill(p.list_hover).on_press(move |s: &mut App, tx: &mut Tx| {
                    s.environment_ui.create_worktree_open = true;
                    s.environment_ui.new_branch_name = TextEdit::new(&q);
                    tx.focus(NEW_WORKTREE_NAME_KEY, false);
                });
            }
            list = list.child(item);
        }
        // `<div className="px-3 pt-2"><Text variant="small" color="tertiary">Local branches</Text></div>`
        let caption = el().px(4.0).pt(2.0).child(text("Local branches").font(t.small).color(p.text3));
        content = content.child(col().w_full().padding(8.0).gap(6.0).child(search).child(caption).child(list));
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
    /// person chooses a mode, and a revoked Mac grant is dropped from its stored set. A grant saved
    /// meanwhile is never written over, and Full access becomes Never ask with its access unchanged.
    fn patch_workspace(&mut self, patch: aiden_json::Value) {
        use aiden_approvals::approval_mode::parse_workspace_approval_change;
        let Some(id) = self.workspace_settings_target_id() else { return };
        // The approvals panel changes approvals only: any other field (`permission`) is dropped, so a
        // patch that holds no approval change never widens the workspace's reach.
        let saved = match parse_workspace_approval_change(&patch) {
            Ok(None) => return,
            Ok(Some(_)) => {
                let fields = patch.as_object().into_iter().flat_map(|patch| {
                    ["approvalMode", "clearMacGrants", "revokeMacGrant"]
                        .into_iter()
                        .filter_map(|key| patch.get(key).map(|value| (key.to_owned(), value.clone())))
                });
                self.update_workspace(&id, &aiden_json::Value::Object(fields.collect())).map(drop)
            }
            Err(err) => Err(err),
        };
        if let Err(err) = saved {
            self.toast_error_now(aiden_feature_settings::approvals::workspace_save_failure(&patch), Some(&err));
        }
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

    pub fn open_workspace_settings_for(&mut self, workspace_id: &str, opener: Option<&str>) {
        self.open_workspace_settings_for_tab(
            workspace_id,
            aiden_feature_settings::workspace_settings::WorkspaceSettingsTab::General,
            opener,
        );
    }

    pub fn open_workspace_settings_for_tab(
        &mut self,
        workspace_id: &str,
        tab: aiden_feature_settings::workspace_settings::WorkspaceSettingsTab,
        opener: Option<&str>,
    ) {
        self.settings_ui.workspace_return = None;
        let Some(ws) = self.workspaces.iter().find(|w| w.id == workspace_id).cloned() else { return };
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
        self.environment_ui.workspace_settings_ui.reset_for(&ws.name, tab);
        self.environment_ui.workspace_settings_dialog = DialogState::new();
        self.environment_ui.workspace_settings_dialog.open(&mut self.shell.layers, opener);
    }

    fn open_settings_from_workspace(
        &mut self,
        section: aiden_settings_core::SettingsSection,
        tab: aiden_feature_settings::workspace_settings::WorkspaceSettingsTab,
    ) {
        let return_ctx = self.workspace_settings_target_id().map(|workspace_id| {
            let workspace_name =
                self.workspaces.iter().find(|w| w.id == workspace_id).map(|w| w.name.clone()).unwrap_or_default();
            aiden_feature_settings::workspace_settings::WorkspaceSettingsReturnContext {
                workspace_id,
                workspace_name,
                tab,
            }
        });
        self.close_workspace_settings();
        App::navigate(self, aiden_shell_core::route::Route::Settings { section: Some(section.id().to_owned()) });
        // Arriving starts a visit with no way back but the app; this one leads back to the dialog.
        if matches!(self.route(), aiden_shell_core::route::Route::Settings { .. }) {
            self.settings_ui.workspace_return = return_ctx;
        }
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
        let mut patch = Object::new();
        patch.insert(key, value.unwrap_or(Value::Null));
        let saved = self.update_workspace(&ws_id, &Value::Object(patch)).map(drop);
        match saved {
            Ok(()) => Some(ws_id),
            Err(err) => {
                self.toast_error_now(failure, Some(&err));
                None
            }
        }
    }
    fn workspace_str_list(&self, key: &str) -> Vec<String> {
        let Some(ws_id) = self.workspace_settings_target_id() else {
            return Vec::new();
        };
        self.services
            .stores
            .get_workspace(&ws_id)
            .ok()
            .flatten()
            .and_then(|v| v.get(key).and_then(Value::as_array).cloned())
            .map(|arr| arr.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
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
        let failure = "Couldn't change memory for this workspace.";
        self.save_workspace_field("memoryEnabled", Some(Value::Bool(enabled)), failure);
    }
    fn open_memory_settings(&mut self, _tx: &mut Tx) {
        use aiden_feature_settings::workspace_settings::WorkspaceSettingsTab;
        self.open_settings_from_workspace(aiden_settings_core::SettingsSection::Memory, WorkspaceSettingsTab::General);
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
        let Some(ws_id) = self.workspace_settings_target_id() else { return String::new() };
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
        let Some(ws_id) = self.workspace_settings_target_id() else { return "ask".to_owned() };
        self.workspace_permission_for(&ws_id)
    }
    fn ws_set_name(&mut self, name: String) {
        let trimmed = name.trim().to_owned();
        if !trimmed.is_empty() {
            self.save_workspace_field("name", Some(Value::from(trimmed.as_str())), "Couldn't rename this workspace.");
        }
    }
    fn ws_open_folder(&mut self) {
        if let Some(folder) = self.ws_folder_path()
            && let Err(err) = self.env.opener.open(aiden_core::OpenRequest::Reveal(PathBuf::from(folder)))
        {
            self.toast_error_now("Couldn't open this folder.", Some(&err));
        }
    }
    fn ws_set_permission(&mut self, permission: &str) {
        let Some(ws_id) = self.workspace_settings_target_id() else { return };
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
        use aiden_feature_settings::workspace_settings::{WorkspaceSkillChoice, WorkspaceSkillSource};
        let Some(ws_id) = self.workspace_settings_target_id() else { return Vec::new() };
        let Some(snapshot) = self.services.skills.as_ref().and_then(|s| s.snapshot(&ws_id)) else { return Vec::new() };
        aiden_skills::workspace_skill_choices(&snapshot)
            .into_iter()
            .map(|c| WorkspaceSkillChoice {
                key: c.key,
                name: c.name,
                description: c.description,
                source: match c.source {
                    aiden_skills::SkillSource::Configured => WorkspaceSkillSource::Configured,
                    aiden_skills::SkillSource::Workspace => WorkspaceSkillSource::Workspace,
                    aiden_skills::SkillSource::Global => WorkspaceSkillSource::Global,
                    aiden_skills::SkillSource::Builtin => WorkspaceSkillSource::Builtin,
                },
                available: c.available,
                unavailable_reason: c.unavailable_reason,
                off_here: c.off_here,
                user_only: c.user_only,
            })
            .collect()
    }
    fn ws_disabled_skills(&self) -> Vec<String> {
        self.workspace_str_list("disabledSkills")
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
                    preset_id: server.preset_id,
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
        self.workspace_str_list("disabledMcpServerIds")
    }
    fn ws_set_disabled_mcp_server_ids(&mut self, disabled: Vec<String>) {
        let list = (!disabled.is_empty()).then(|| Value::Array(disabled.into_iter().map(Value::from).collect()));
        self.save_workspace_field("disabledMcpServerIds", list, "Couldn't save this connector choice.");
    }
    fn ws_open_skills_settings(&mut self, _tx: &mut Tx) {
        use aiden_feature_settings::workspace_settings::WorkspaceSettingsTab;
        self.open_settings_from_workspace(aiden_settings_core::SettingsSection::Skills, WorkspaceSettingsTab::Skills);
    }
    fn ws_open_connectors_settings(&mut self, _tx: &mut Tx) {
        use aiden_feature_settings::workspace_settings::WorkspaceSettingsTab;
        self.open_settings_from_workspace(aiden_settings_core::SettingsSection::Mcp, WorkspaceSettingsTab::Connectors);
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
