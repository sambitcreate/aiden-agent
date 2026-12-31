//! What the shell needs from the app: [`SidebarHost`] (the chat list and its actions) and
//! [`ChatTopBarHost`] (the open chat's header), plus the shell's own UI state ([`ShellUi`]),
//! which the app keeps and hands back through [`ShellUiAccess`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use aiden_keymap::overrides::{EffectiveBindings, Undefined, effective_bindings};
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::sidebar::{
    DropPlacement, GroupMenuItem, SidebarChatSort, SidebarProjectSort, SidebarRowPullRequest, SidebarView,
    SidebarWorkspace,
};
use aiden_ui::components::overlay::{DialogState, MenuState};
use aiden_ui::components::shell::{SidebarLimits, SplitView};
use aiden_ui::layers::LayerStack;
use aiden_ui::platform::Host;
use rune::{El, KeyEvent, TextEdit, Tx};

use aiden_shell_core::sidebar::organize::{SidebarMachineFilter, SidebarProjectGrouping};

use crate::focus_recovery::FocusRecovery;
use crate::focus_regions::RegionSpec;
use crate::held_modifier_reveal::{HeldModifier, HeldModifierReveal, chat_jump_reveal_sets, keyboard_platform};
use crate::resize::ResizeDrag;
use crate::roving::RovingState;
use crate::selection::RangeSelection;

/// One chat in the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct SidebarChat {
    pub id: String,
    pub workspace_id: String,
    pub title: String,
    pub created_at: f64,
    pub last_activity_at: f64,
    pub state: ChatRowState,
    /// Unseen output (never shown on the open chat).
    pub unread: bool,
    /// The newest output is a failed turn.
    pub failed: bool,
    /// Extra work beyond a Working run (a rename in flight).
    pub busy: bool,
    /// An unsent draft: “New chat” in italics, `Unsent draft`.
    pub draft: bool,
    /// [`started_by_label`] for the chat or Bot that started this one.
    pub started_by_chat: Option<String>,
    /// The source chat's label when this chat is a fork.
    pub forked_from: Option<String>,
    pub worktree_branch: Option<String>,
    pub pull_request: Option<SidebarRowPullRequest>,
    /// Newest assistant reply time (ms) for Inbox Updates / Done placement.
    pub last_assistant_at: Option<f64>,
    /// Newest assistant message sequence index for read-marker comparisons.
    pub last_assistant_sequence: Option<f64>,
    /// Local pending attention (detached / interrupted / keep-going goal).
    pub attention: Option<aiden_shell_core::inbox::InboxAttention>,
    /// When the current Needs you wait began (ms).
    pub attention_since: Option<f64>,
    /// Request summary for tooltip / `aria-description` (never drawn inline).
    pub attention_summary: Option<String>,
    /// When the current Working run started (ms).
    pub run_started_at: Option<f64>,
    /// Pin / Done / Snooze triage entry for this chat.
    pub triage: Option<aiden_shell_core::inbox::ChatTriageEntry>,
    /// A paired computer's chat (TS `RemoteSidebarChat`): its `id` is the host-qualified key.
    pub remote: Option<SidebarRemoteChatRef>,
}

/// Where a paired computer's sidebar chat lives (TS `RemoteSidebarChat`'s host parts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarRemoteChatRef {
    pub host_id: String,
    pub host_label: String,
    pub chat_id: String,
    /// The host is not connected: the row is last-known (TS `stale`).
    pub stale: bool,
    /// What the row's menu offers (TS `remoteChatRowActions`).
    pub actions: Vec<crate::row_menus::RemoteRowAction>,
    /// The host takes Pin, Mark done and Snooze (`chat-triage-v1`).
    pub can_triage: bool,
    /// The host takes Mark read.
    pub can_mark_read: bool,
}

/// The Organize menu's computer choices (TS `SidebarMachineMenuOptions`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarMachines {
    /// Paired hosts by id and label; without any, the menu offers no computer choices.
    pub hosts: Vec<(String, String)>,
    pub filter: SidebarMachineFilter,
    pub grouping: SidebarProjectGrouping,
}

/// A workspace that lives on a paired computer (TS `RemoteSidebarProject`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarRemoteProject {
    /// Host-qualified project key.
    pub key: String,
    pub name: String,
    pub search_text: Option<String>,
    pub created_at: Option<f64>,
    pub last_activity_at: Option<f64>,
    pub host_id: String,
    pub host_label: String,
    pub workspace_id: String,
    pub branch_name: Option<String>,
    pub stale: bool,
}

/// Paired computers' rows, combined with this computer's under the machine filter and the
/// cross-machine grouping (TS `combineSidebarRows`): the outline organizes them with the local
/// rows through the same `organizeSidebar`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarRemoteRows {
    /// Whether this computer's projects and chats show under the machine filter.
    pub show_local: bool,
    /// Groups whose primary is a paired computer's project, in combine order.
    pub projects: Vec<SidebarRemoteProject>,
    /// Paired computers' chats (`remote` set), with merged groups' project keys applied.
    pub chats: Vec<SidebarChat>,
    /// The machines a merged group spans, by project key (TS `projectEntryMachineLabels`).
    pub machine_labels: BTreeMap<String, Vec<String>>,
    /// The open remote chat's host-qualified key.
    pub open_key: Option<String>,
    /// The Organize menu's computer choices.
    pub machines: SidebarMachines,
    /// Every paired computer's chats as the Inbox reads them, before the computer filter.
    pub inbox: Vec<aiden_shell_core::inbox::InboxRemoteRows>,
    pub inbox_hosts: Vec<aiden_shell_core::inbox::InboxHost>,
}

impl SidebarChat {
    pub fn new(id: &str, workspace_id: &str, title: &str, at: f64) -> Self {
        Self {
            id: id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            title: title.to_owned(),
            created_at: at,
            last_activity_at: at,
            state: ChatRowState::Idle,
            unread: false,
            failed: false,
            busy: false,
            draft: false,
            started_by_chat: None,
            forked_from: None,
            worktree_branch: None,
            pull_request: None,
            last_assistant_at: None,
            last_assistant_sequence: None,
            attention: None,
            attention_since: None,
            attention_summary: None,
            run_started_at: None,
            triage: None,
            remote: None,
        }
    }
}

/// TS `startedByChatLabel`.
pub fn started_by_chat_label(title: &str) -> String {
    if title.trim().is_empty() { "Started by a deleted chat".to_owned() } else { format!("Started by “{title}”") }
}

/// What started a chat, by the name it shows (TS `ChatStartedByV1` with `ChatLeadNames`); the
/// name is `None` (or blank) once the lead is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatLead<'a> {
    Chat(Option<&'a str>),
    Bot(Option<&'a str>),
}

fn lead_name(name: Option<&str>) -> Option<&str> {
    name.map(str::trim).filter(|n| !n.is_empty())
}

/// TS `startedByLabel`: the header line and the sidebar row's description.
#[must_use]
pub fn started_by_label(lead: ChatLead<'_>) -> String {
    match lead {
        ChatLead::Chat(title) => started_by_chat_label(lead_name(title).unwrap_or_default()),
        ChatLead::Bot(name) => {
            lead_name(name).map_or_else(|| "Started by a deleted Bot".to_owned(), |n| format!("Started by {n}"))
        }
    }
}

/// TS `fromLeadLabel`: the label under a message the lead sent into the chat.
#[must_use]
pub fn from_lead_label(lead: ChatLead<'_>) -> String {
    match lead {
        ChatLead::Chat(title) => {
            lead_name(title).map_or_else(|| "From the chat that started this one".to_owned(), |t| format!("From “{t}”"))
        }
        ChatLead::Bot(name) => {
            lead_name(name).map_or_else(|| "From the Bot that started this one".to_owned(), |n| format!("From {n}"))
        }
    }
}

/// Which destinations and studio rows exist (`AppCapabilities` and the v0.1 cut).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavCapabilities {
    pub scheduled: bool,
    pub bots: bool,
    pub create_images: bool,
    /// The Inbox view in Organize (M2).
    pub inbox: bool,
    /// The Profile footer row (D10).
    pub profile: bool,
    /// The New chat in… chevron beside New Agent (D26).
    pub new_chat_in: bool,
}

impl NavCapabilities {
    /// v0.1: New Agent and New chat in… only; Scheduled, Bots, Images, Inbox and Profile hidden.
    pub const V0_1: Self =
        Self { scheduled: false, bots: false, create_images: false, inbox: false, profile: false, new_chat_in: true };
    /// v0.2: adds Inbox view in the Organize menu.
    pub const V0_2: Self =
        Self { scheduled: false, bots: false, create_images: false, inbox: true, profile: false, new_chat_in: true };
    /// v0.3: adds the Scheduled destination (plan §10 v0.3 "scheduled tasks"; the desktop's
    /// sidebar caps).
    pub const V0_3: Self =
        Self { scheduled: true, bots: false, create_images: false, inbox: true, profile: false, new_chat_in: true };
    /// Everything, for component tests that port the full React surface.
    pub const FULL: Self =
        Self { scheduled: true, bots: true, create_images: true, inbox: true, profile: true, new_chat_in: true };
}

/// The chat list's load state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    #[default]
    Ready,
    Error,
}

/// The sidebar's data, owned by the app.
#[derive(Clone, Debug, PartialEq)]
pub struct SidebarData {
    pub workspaces: Vec<SidebarWorkspace>,
    pub chats: Vec<SidebarChat>,
    pub open_chat: Option<String>,
    /// The route path (`/scheduled`, `/settings`, `/chat/…`).
    pub pathname: String,
    pub caps: NavCapabilities,
    pub load: LoadState,
    /// Now, in ms since the epoch (Recent sections).
    pub now: f64,
    pub utc_offset_ms: i64,
    /// System 12/24-hour clock format for Inbox snooze status and presets.
    pub clock_format: aiden_shell_core::inbox::ClockFormat,
    pub new_agent_disabled: bool,
    /// Why Settings and per-workspace New chat are unavailable, if they are.
    pub settings_blocked: Option<String>,
}

impl Default for SidebarData {
    fn default() -> Self {
        Self {
            workspaces: Vec::new(),
            chats: Vec::new(),
            open_chat: None,
            pathname: "/".to_owned(),
            caps: NavCapabilities::V0_1,
            load: LoadState::Ready,
            now: 0.0,
            utc_offset_ms: 0,
            clock_format: aiden_shell_core::inbox::ClockFormat::Hour12,
            new_agent_disabled: false,
            settings_blocked: None,
        }
    }
}

/// The open chat's Git state, as the header reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitInfo {
    pub is_repo: bool,
    pub branch: Option<String>,
    pub detached: bool,
}

/// The workspace chip's data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChipData {
    pub name: String,
    pub folder_path: Option<String>,
    /// Workspace access is on (`permission !== "none"`).
    pub access: bool,
    /// `None` until Git has been read.
    pub git: Option<GitInfo>,
    pub no_workspace: bool,
}

impl ChipData {
    /// TS `WorkspaceChip`'s status line.
    pub fn status_line(&self) -> Option<String> {
        self.folder_path.as_ref()?;
        if !self.access {
            return Some("Workspace access is off".to_owned());
        }
        let git = self.git.as_ref()?;
        if !git.is_repo {
            return Some("Not a Git repository".to_owned());
        }
        match &git.branch {
            Some(b) if !git.detached => Some(b.clone()),
            _ if git.detached => Some("Detached HEAD".to_owned()),
            _ => None,
        }
    }

    /// The chip reads as a repository.
    pub fn is_repo(&self) -> bool {
        self.folder_path.is_some() && self.access && self.git.as_ref().is_some_and(|g| g.is_repo)
    }
}

/// The open chat's header data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopBarData {
    pub chat_id: Option<String>,
    pub title: String,
    /// A saved chat (a draft shows its title as plain text, no menu).
    pub persisted: bool,
    pub workspace: Option<ChipData>,
}

/// Extra metadata for an interactive workspace chip menu (v0.2 `WorkspaceChip`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceChipMenuInfo {
    pub github_url: Option<String>,
    pub can_open_terminal: bool,
    pub has_own_settings: bool,
    /// "Attach to workspace…" / "Move to workspace…" for a saved chat.
    pub move_chat: Option<MoveChatItem>,
}

/// The chip menu's item that changes the chat's workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveChatItem {
    /// A No workspace chat attaches; any other chat moves.
    pub attach: bool,
    /// Why it can't run now is the dialog's to say; the item only waits.
    pub disabled: bool,
}

/// Action selected from the workspace chip dropdown menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceChipAction {
    OpenFolder,
    OpenInTerminal,
    OpenOnGitHub,
    CopyFolderPath,
    CopyBranchName,
    OpenWorkspaceSettings,
    /// Opens the Attach / Move to workspace dialog.
    MoveChat,
}

/// One tool tab offered by the chat top bar's workspace tool buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopBarToolTab {
    Review,
    Browser,
    Devices,
    Files,
    Context,
    Subagents,
}

impl TopBarToolTab {
    pub fn id(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Browser => "browser",
            Self::Devices => "devices",
            Self::Files => "files",
            Self::Context => "context",
            Self::Subagents => "subagents",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Review => "Changes",
            Self::Browser => "Browser",
            Self::Devices => "Device",
            Self::Files => "Files",
            Self::Context => "Context",
            Self::Subagents => "Subagents",
        }
    }
}

/// Data for the chat top bar's trailing workspace tool buttons (`WorkspaceToolButtons`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopBarTools {
    pub has_workspace: bool,
    pub has_folder: bool,
    pub has_folder_access: bool,
    pub is_repo: bool,
    pub quick_view_open: bool,
    pub environment_open: bool,
    /// True when the Environment tools surface is open and visible (not covered/inert under Quick View).
    pub tools_presented: bool,
    pub active_tab: Option<TopBarToolTab>,
    pub terminal_open: bool,
    pub git_busy: bool,
    /// True once a running Git operation has lasted at least [`crate::top_bar_presence::GIT_BUSY_DIM_DELAY_MS`].
    /// While `git_busy` is true and `git_dimmed` is false, workspace tool clicks are refused
    /// immediately without visually dimming the buttons.
    pub git_dimmed: bool,
    /// True when the Subagents capability is on (`AIDEN_SUBAGENTS_ENABLED != "0"`).
    /// Offers the "Subagents" item inside "More workspace tools" without adding any running count to the toolbar.
    pub subagents_enabled: bool,
    /// True when Device simulator/emulator tools are enabled (`capabilities.devices`).
    pub devices_enabled: bool,
}

/// The design chat column the header sits in while design mode is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesignHeader {
    /// The column's width, which the header's container queries measure.
    pub width: f32,
    /// The column ends at the window's trailing edge (the stacked layout), under the window controls.
    pub trailing_edge: bool,
}

/// Which menu is open (one at a time, as Radix's modal menus behave).
#[derive(Clone, Debug, PartialEq)]
pub enum OpenMenu {
    Organize,
    AddWorkspace,
    /// A workspace group's ••• menu.
    Group(String),
    /// A chat row's ••• menu, or its context menu at a window point.
    Row {
        chat: String,
        at: Option<(f32, f32)>,
    },
    /// The Inbox row's Snooze preset submenu, open beside its row menu.
    InboxSnooze {
        chat: String,
        at: Option<(f32, f32)>,
        /// The Snooze trigger's row in the row menu (highlighted again on ArrowLeft).
        trigger_row: usize,
    },
    /// The chat title menu in the header.
    Title,
    /// The workspace chip menu in the header.
    WorkspaceChip,
    /// The "More workspace tools" overflow menu in the header.
    WorkspaceTools,
}

/// Which dialog is open.
#[derive(Clone, Debug, PartialEq)]
pub enum ShellDialog {
    /// Rename chat, from a row or the header.
    Rename { chat: String, from_title: bool },
    /// Delete this chat? / Delete n chats?
    Delete { chats: Vec<(String, String)>, return_to: Option<String> },
}

/// The shell's own UI state.
#[derive(Clone, Debug)]
pub struct ShellUi {
    pub host: Host,
    pub dark: bool,
    /// The person's applied appearance; `None` draws the fallback palette for `dark`.
    pub appearance: Option<aiden_theme::AppliedAppearance>,
    pub translucent_sidebar: bool,
    pub viewport: (f32, f32),
    pub layers: LayerStack,
    pub split: SplitView,
    pub search: TextEdit,
    pub search_focused: bool,
    /// The open dialog's text field holds focus.
    pub dialog_input_focused: bool,
    /// Rename chat's field.
    pub rename_edit: TextEdit,
    pub view: SidebarView,
    pub chat_sort: SidebarChatSort,
    pub project_sort: SidebarProjectSort,
    pub project_order: Vec<String>,
    /// Workspace ids the person expanded.
    pub expanded: BTreeSet<String>,
    /// Workspace ids whose Show n more was pressed.
    pub revealed: BTreeSet<String>,
    /// Paired computers' project keys the person expanded; kept in memory only
    /// (TS `expandedRemoteKeys`).
    pub expanded_remote: BTreeSet<String>,
    /// Paired computers' project keys whose Show n more was pressed (TS `revealedRemoteKeys`).
    pub revealed_remote: BTreeSet<String>,
    pub selection: RangeSelection,
    pub roving: RovingState,
    pub recovery: FocusRecovery,
    pub menu: Option<OpenMenu>,
    pub menu_state: MenuState,
    pub dialog: Option<ShellDialog>,
    pub dialog_state: DialogState,
    /// The last failure a dialog or bulk action reported (shown as a toast by the app).
    pub notice: Option<String>,
    /// Zero-dirty state machine (`Idle | Pending | Shown | Picked`) for held-modifier shortcut hints.
    pub shortcut_reveal: HeldModifierReveal,
    /// The person holds the shortcut modifier: rows show their ⌘-number hints.
    pub shortcuts_revealed: bool,
    /// The modifier chords that reveal the hints (`chatShortcutRevealModifierSets`), from the
    /// `chat.jump.N` bindings in force.
    pub shortcut_reveal_sets: Vec<Vec<HeldModifier>>,
    /// Host clock (ms) when a held Command modifier will reveal `⌘1-9` hints.
    pub shortcut_reveal_due_ms: Option<f64>,
    /// Target key to restore focus to when closing the active menu (overrides the anchor when
    /// opened from a chat row via `Shift+F10` / `ContextMenu`).
    pub(crate) menu_return: Option<String>,
    /// Workspace group currently being drag-reordered (`project_key`).
    pub dragging_project: Option<String>,
    /// Active drop indicator target `(project_key, placement)` during workspace drag-reorder.
    pub project_drop_target: Option<(String, DropPlacement)>,
    pub divider_drag: Option<ResizeDrag>,
    /// The activity mark's clock, seconds.
    pub mark_time: f64,
    /// Rows the list held at the last commit, for focus recovery.
    pub last_rows: Vec<String>,
    /// The chat row the pointer is over (`group-hover/chat-row`).
    pub hovered_row: Option<String>,
    /// The chat row focus is inside (`group-focus-within/chat-row`).
    pub focused_row: Option<String>,
    /// Warm-streak hover preview state machine for sidebar chat rows (`Idle -> Hovering -> Showing <-> Warm`).
    pub hover_preview: crate::hover_preview::HoverPreview,
    /// True when assistive technology / screen-reader reading mode is active (guards stray-key type-to-compose).
    pub a11y_active: bool,
    /// Resolved window chrome for this window (`Mac`, `Aiden` Linux title bar, or `System`).
    pub window_chrome: aiden_shared::window_chrome::WindowChrome,
    /// Optional explicit override for rendering the in-bar main menu button (☰) on Linux
    /// (e.g. `Some(true)` on Hyprland/tiling WMs with system chrome per `#1079`).
    pub window_menu_button: Option<bool>,
    /// Whether the window is currently full screen (hides Aiden-drawn window controls).
    pub window_full_screen: bool,
    /// Whether a docked right-edge Environment panel occupies the top-right corner instead of the
    /// chat header.
    pub docked_right_panel: bool,
    /// Stateful Inbox view controller (freeze, 400 ms Needs-you leave debounce, Earlier cap,
    /// Working shelf collapse, shortcut order, focus-follows-removal).
    pub inbox_state: crate::inbox_view::InboxViewState,
    /// Whether the Inbox list order is frozen while the pointer is over it (`data-inbox-frozen`).
    pub inbox_frozen: bool,
    /// Frozen Inbox section snapshot `(section_id, section_label, ordered_chat_ids)`.
    pub inbox_frozen_sections: Option<Vec<(String, String, Vec<String>)>>,
    /// Whether "Show N more" has been expanded in the Inbox Earlier shelf.
    pub inbox_show_all_earlier: bool,
    /// Whether the Inbox Working shelf is collapsed.
    pub inbox_working_collapsed: bool,
    /// Last Inbox selectable chat order that contained the open chat (for `⇧⌘[` / `⇧⌘]` after Done/Snooze).
    pub inbox_last_active_order: Vec<String>,
    /// Chat id last seen by the top-bar workspace tool strip (`ToolbarPresence resetKey`).
    pub top_bar_tools_chat: Option<String>,
    /// The workspace tool button that holds keyboard focus (Terminal, Review or Files), so a
    /// control that loses its availability can hand focus to its neighbour (`handOffFocus`).
    pub top_bar_focused_tool: Option<String>,
    /// The tool availability the strip last presented (workspace, folder, access, repository):
    /// a mid-chat change slides, a chat switch lands at once.
    pub top_bar_tools_signature: Option<(bool, bool, bool, bool)>,
    /// Whether mid-chat workspace tool additions/removals should animate (`false` on first render
    /// and on chat switches).
    pub top_bar_animate_tools: bool,
}

impl ShellUi {
    /// Follow the `chat.jump.N` bindings now in force: the chord that runs them is the one that,
    /// held, reveals their hints.
    pub fn follow_chat_jump_bindings(&mut self, bindings: &EffectiveBindings) {
        self.shortcut_reveal_sets = chat_jump_reveal_sets(bindings, keyboard_platform(self.host));
    }

    /// Synchronises the legacy `shortcuts_revealed` / `shortcut_reveal_due_ms` fields from
    /// [`Self::shortcut_reveal`].
    pub fn sync_shortcut_reveal_fields(&mut self) {
        self.shortcuts_revealed = self.shortcut_reveal.is_shown();
        self.shortcut_reveal_due_ms = self.shortcut_reveal.due_ms();
    }

    /// Suppresses held-modifier jump digits after a `⌘`-click multi-select until modifier release.
    pub fn mark_shortcut_reveal_picked(&mut self) -> bool {
        let dirty = self.shortcut_reveal.mark_picked();
        self.sync_shortcut_reveal_fields();
        dirty
    }

    /// A shell in a `viewport` window, sidebar open at the saved `width` unless `collapsed`.
    pub fn new(host: Host, viewport: (f32, f32), collapsed: bool, width: f32) -> Self {
        Self {
            host,
            dark: false,
            translucent_sidebar: false,
            viewport,
            layers: LayerStack::new(),
            split: SplitView::with_limits(SidebarLimits::APP, collapsed, width, viewport.0),
            search: TextEdit::default(),
            search_focused: false,
            dialog_input_focused: false,
            rename_edit: TextEdit::default(),
            view: SidebarView::Projects,
            chat_sort: SidebarChatSort::LastActivity,
            project_sort: SidebarProjectSort::LastActivity,
            project_order: Vec::new(),
            expanded: BTreeSet::new(),
            revealed: BTreeSet::new(),
            expanded_remote: BTreeSet::new(),
            revealed_remote: BTreeSet::new(),
            selection: RangeSelection::new(),
            roving: RovingState::new(),
            recovery: FocusRecovery::new(),
            menu: None,
            menu_state: MenuState::new(),
            dialog: None,
            dialog_state: DialogState::new(),
            notice: None,
            shortcut_reveal: HeldModifierReveal::new(),
            shortcuts_revealed: false,
            shortcut_reveal_sets: chat_jump_reveal_sets(&effective_bindings(Undefined, None), keyboard_platform(host)),
            shortcut_reveal_due_ms: None,
            menu_return: None,
            dragging_project: None,
            project_drop_target: None,
            divider_drag: None,
            mark_time: 0.0,
            last_rows: Vec::new(),
            appearance: None,
            hovered_row: None,
            focused_row: None,
            hover_preview: crate::hover_preview::HoverPreview::new(),
            a11y_active: false,
            window_chrome: if host == Host::MacOs {
                aiden_shared::window_chrome::WindowChrome::Mac
            } else {
                aiden_shared::window_chrome::WindowChrome::System
            },
            window_menu_button: None,
            window_full_screen: false,
            docked_right_panel: false,
            inbox_state: crate::inbox_view::InboxViewState::default(),
            inbox_frozen: false,
            inbox_frozen_sections: None,
            inbox_show_all_earlier: false,
            inbox_working_collapsed: false,
            inbox_last_active_order: Vec::new(),
            top_bar_tools_chat: None,
            top_bar_focused_tool: None,
            top_bar_tools_signature: None,
            top_bar_animate_tools: false,
        }
    }

    /// Whether the leading top bar should render the in-bar `Main menu` (☰) button.
    pub fn has_window_menu_button(&self) -> bool {
        self.window_menu_button.unwrap_or(self.window_chrome == aiden_shared::window_chrome::WindowChrome::Aiden)
    }

    /// Left padding that keeps a full-width header clear of the window controls and the leading
    /// cluster while the sidebar is collapsed; nothing while it is open
    /// (`useSplitViewCollapsedHeaderInset`).
    pub fn collapsed_header_inset(&self) -> Option<f32> {
        let collapsed = self.split.state().collapsed;
        collapsed
            .then(|| crate::look::collapsed_header_inset_with_menu(self.window_chrome, self.has_window_menu_button()))
    }

    /// Updates the top-bar tool strip's chat reset key: mid-chat updates animate, while the first
    /// render and chat switches land immediately with no slide.
    pub fn sync_top_bar_chat(&mut self, chat_id: Option<&str>) {
        let next = chat_id.map(str::to_owned);
        if self.top_bar_tools_chat.is_some() && self.top_bar_tools_chat == next {
            self.top_bar_animate_tools = true;
        } else {
            self.top_bar_tools_chat = next;
            self.top_bar_animate_tools = false;
        }
    }

    /// Whether the chat row `key` is hovered or holds focus.
    pub fn row_hot(&self, key: &str) -> bool {
        self.hovered_row.as_deref() == Some(key) || self.focused_row.as_deref() == Some(key)
    }

    pub fn menu_open(&self, menu: &OpenMenu) -> bool {
        self.menu.as_ref() == Some(menu)
    }

    /// Opens `menu` (closing any other); `keyboard` highlights its first item.
    pub fn open_menu(&mut self, menu: OpenMenu, keyboard: bool) {
        let _ = self.hover_preview.suppress();
        self.menu = Some(menu);
        self.menu_return = None;
        self.menu_state.set_open(&mut self.layers, true, keyboard);
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
        self.menu_return = None;
        self.menu_state.set_open(&mut self.layers, false, false);
    }

    pub fn open_dialog(&mut self, dialog: ShellDialog, opener: Option<&str>) {
        let _ = self.hover_preview.suppress();
        self.dialog = Some(dialog);
        self.dialog_state = DialogState::new();
        self.dialog_state.open(&mut self.layers, opener);
    }

    pub fn close_dialog(&mut self) {
        self.dialog = None;
        self.dialog_state.close(&mut self.layers);
    }

    /// A menu or dialog is open (F6 and the command bridge stand down).
    pub fn overlay_open(&self) -> bool {
        self.menu.is_some() || self.dialog.is_some()
    }
}

/// The app keeps the shell's UI state.
pub trait ShellUiAccess: 'static {
    fn ui(&self) -> &ShellUi;
    fn ui_mut(&mut self) -> &mut ShellUi;
}

/// The sidebar's data and actions.
pub trait SidebarHost: ShellUiAccess {
    fn sidebar(&self) -> &SidebarData;
    fn open_chat(&mut self, id: &str, tx: &mut Tx);
    /// New Agent (`None`) or New chat in a workspace.
    fn new_chat(&mut self, workspace_id: Option<&str>, tx: &mut Tx);
    /// Opens the New chat in… palette.
    fn new_chat_in(&mut self, tx: &mut Tx);
    /// Scheduled, Bots, Images, Settings, Profile.
    fn navigate(&mut self, path: &str, tx: &mut Tx);
    fn rename_chat(&mut self, id: &str, title: &str) -> Result<(), String>;
    fn delete_chat(&mut self, id: &str) -> Result<(), String>;
    /// `chatDeleteTaskNote`: the scheduled tasks that post into these chats and keep running in
    /// their own. Empty when none do.
    fn chat_delete_task_note(&self, _ids: &[String]) -> String {
        String::new()
    }
    /// Open folder as workspace… answered with a folder.
    fn add_workspace_folder(&mut self, path: PathBuf, tx: &mut Tx);
    fn new_empty_workspace(&mut self, tx: &mut Tx);
    /// A workspace group menu action other than New chat and Open latest chat.
    fn workspace_action(&mut self, workspace_id: &str, item: GroupMenuItem, tx: &mut Tx);
    /// Retry after the chat list failed to load.
    fn retry_load(&mut self, tx: &mut Tx);
    /// Persist a preference (`aiden-agent.sidebar-width`, `…-collapsed`, the sidebar prefs).
    fn persist(&mut self, key: &str, value: String);
    /// Whether history can go back and forward.
    fn history(&self) -> (bool, bool) {
        (false, false)
    }
    /// Go back (`-1`) or forward (`1`) in history.
    fn traverse(&mut self, _direction: i32, _tx: &mut Tx) {}
    /// The generated-title reveal the sidebar row for its chat draws (TS `GeneratedTitleReveal`
    /// in `chat-sidebar.tsx`). The desktop host feeds it from `ChatTopBarHost::title_reveal`.
    fn sidebar_title_reveal(&self) -> Option<&crate::top_bar_presence::TitleReveal> {
        None
    }
    /// The window's areas for F6, beyond the sidebar (the conversation, the message box, the
    /// panel), in visiting order. The shell adds the sidebar.
    fn regions(&self) -> Vec<RegionSpec> {
        Vec::new()
    }
    /// The command bridge: a key before built-in navigation (TS `CommandSystemProvider`'s
    /// capture phase). True when a command took it.
    fn command_key(&mut self, _ev: &KeyEvent, _tx: &mut Tx) -> bool {
        false
    }
    /// Workspace path formatting in workspace group headers (`settings.appearance.showWorkspacePaths`
    /// / `workspacePathFormat`). Defaults to `None` (hidden) so hosts and goldens without an
    /// opt-in keep single-line workspace rows.
    fn workspace_path_format(&self) -> Option<aiden_theme::WorkspacePathFormat> {
        None
    }
    /// NOTE(S-final3): the update banner (`UpdateReadyBanner`) the footer shows above Profile, or
    /// `None` while there is nothing to say. The host draws it (it owns the updater).
    fn update_banner(&self) -> Option<rune::El> {
        None
    }
    /// Opens the Linux Aiden-drawn main menu popup (`Main menu` button in the leading cluster).
    fn open_main_menu(&mut self, _tx: &mut Tx) {}
    /// Apply an Inbox triage action (Pin/Unpin/Done/Undone/Snooze/Unsnooze) to a chat.
    fn triage_chat(
        &mut self,
        _id: &str,
        _kind: aiden_shell_core::inbox::InboxTriageKind,
        _until: Option<f64>,
        _tx: &mut Tx,
    ) {
    }
    /// Mark a chat read / acknowledge a failed run from an Inbox row.
    fn mark_chat_read(&mut self, _id: &str, _tx: &mut Tx) {}
    /// Whether the workspace is an Aiden-managed worktree: its ••• menu offers "Delete
    /// worktree…" instead of Remove (TS `workspace.managedWorktree`).
    fn workspace_is_managed_worktree(&self, _workspace_id: &str) -> bool {
        false
    }
    /// "Delete worktree…" chosen in a managed worktree's ••• menu (opens the confirmation).
    fn delete_worktree_requested(&mut self, _workspace_id: &str, _tx: &mut Tx) {}
    /// NOTE(G-peers): paired-computer host status / groups section shown below PrimaryNav.
    fn peer_hosts_section(&self) -> Option<rune::El> {
        None
    }
    /// NOTE(G-peers): `RemoteConnectionPopover` rendered beside the footer Settings row.
    fn remote_connection_accessory(&self) -> Option<rune::El> {
        None
    }
    /// NOTE(O-peers7): paired computers' rows for the outline (TS `usePeerHostSidebar` +
    /// `remoteSidebarRows` + `combineSidebarRows`). `None` when no computer is paired.
    fn remote_sidebar(&self) -> Option<&SidebarRemoteRows> {
        None
    }
    /// Design mode's scope (TS `scopeWorkspaceId`): the sidebar lists only this workspace's chats.
    /// A scope with nothing in it shows the full list without ending the scope.
    fn scope_workspace_id(&self) -> Option<String> {
        None
    }
    /// The workspace "Show only <workspace>" offers back after All workspaces
    /// (TS `restorableScopeWorkspaceId`).
    fn restorable_scope_workspace_id(&self) -> Option<String> {
        None
    }
    /// All workspaces was chosen in a scoped sidebar (TS `onClearScope`).
    fn clear_sidebar_scope(&mut self, _tx: &mut Tx) {}
    /// "Show only <workspace>" was chosen (TS `onRestoreScope`).
    fn restore_sidebar_scope(&mut self, _tx: &mut Tx) {}
    /// Mark read on a paired computer's chat (TS `markRemoteChatRead`).
    fn mark_remote_chat_read(&mut self, _host_id: &str, _chat_id: &str, _tx: &mut Tx) {}
    /// Asks a paired computer to save the name of the chat in the row `row` (TS `commitRemoteRename`).
    /// Its answer goes to [`crate::dialogs::settle_remote_rename`]; `Err` when nothing was asked.
    fn rename_remote_chat(&mut self, _row: &str, _chat: &SidebarRemoteChatRef, _title: &str) -> Result<(), String> {
        Ok(())
    }
    /// Pin, Done or Snooze on a paired computer's chat.
    fn triage_remote_chat(
        &mut self,
        _host_id: &str,
        _chat_id: &str,
        _kind: aiden_shell_core::inbox::InboxTriageKind,
        _until: Option<f64>,
        _tx: &mut Tx,
    ) {
    }
    /// The Organize menu chose which computers show.
    fn set_machine_filter(&mut self, _filter: SidebarMachineFilter) {}
    /// The Organize menu chose how workspaces group across computers.
    fn set_project_grouping(&mut self, _grouping: SidebarProjectGrouping) {}
    /// Opens a paired computer's chat (`/host/$hostId/chat/$chatId`).
    fn open_remote_chat(&mut self, _host_id: &str, _chat_id: &str, _tx: &mut Tx) {}
    /// New chat on a paired computer, in one of its workspaces (`/host/$hostId/new`).
    fn new_remote_chat(&mut self, _host_id: &str, _workspace_id: Option<&str>, _tx: &mut Tx) {}
    /// Apple Foundation Models rename state for local chat row menus (`chat-sidebar.tsx`).
    /// `None` omits "Rename with Apple" (default for non-macOS hosts and goldens).
    fn apple_rename_state(&self) -> Option<AppleRenameState> {
        None
    }
    /// `chats:renameWithFoundationModels`: asks Apple Foundation Models to rename `id`.
    fn rename_chat_with_apple(&mut self, _id: &str, _tx: &mut Tx) {}
    /// Extra host-owned state folded into the sidebar's `rune::region_with` structural stamp
    /// (`update_banner`, `peer_hosts_section`, `remote_connection_accessory`, etc.).
    fn sidebar_stamp_extra(&self) -> u64 {
        0
    }
}

/// Apple Foundation Models rename state for a local chat row menu (`chat-sidebar.tsx`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppleRenameState {
    /// `foundationModels.data?.state === "ready"`.
    pub ready: bool,
    /// `foundationModels.isLoading`: the initial status check has not answered yet.
    pub checking: bool,
    /// `appleRenameDetail`: shown in the menu item's description / tooltip / unavailable toast.
    pub detail: String,
    /// `renamingWithAppleId`: the chat currently being renamed with Apple, if any.
    pub renaming_chat_id: Option<String>,
}

/// Compact live update status pill shown in the chat top bar when the user dismisses the
/// update progress toast during an active check/download/verify (`W3-3`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TopBarUpdatePill {
    pub label: String,
    pub tooltip: String,
    pub ready: bool,
}

/// The open chat's header data and actions.
pub trait ChatTopBarHost: ShellUiAccess {
    fn top_bar(&self) -> &TopBarData;
    fn rename_open_chat(&mut self, title: &str) -> Result<(), String>;
    /// Compact live update pill in the titlebar while the update progress toast is collapsed.
    fn top_bar_update_pill(&self) -> Option<TopBarUpdatePill> {
        None
    }
    /// Clicking the compact titlebar update pill re-opens the persistent update progress toast.
    fn expand_update_pill(&mut self, _tx: &mut Tx) {}
    /// Copy title (`copyToClipboard(title, "Chat title")`).
    fn copy_title(&mut self, tx: &mut Tx) {
        let title = self.top_bar().title.clone();
        tx.copy(title);
    }
    /// The generated-title reveal in flight (`ChatTitleRevealEvent` from `chat-layout.tsx`): the
    /// chat, the title that was replaced and the new one. The app keeps it for
    /// `CHAT_TITLE_FADE_OUT_MS + CHAT_TITLE_REVEAL_DURATION_MS + 50` ms and then clears it. The
    /// chat's sidebar row draws it with `top_bar_presence::title_reveal_text`; the header shows
    /// the title whole. The default has no reveal.
    fn title_reveal(&self) -> Option<&crate::top_bar_presence::TitleReveal> {
        None
    }
    /// The `Open` control's folder, discovered editors and remembered choice
    /// (`workspaces:externalEditors` and `editor-preference`). The default is empty, so the
    /// header draws no `Open` and no divider.
    fn top_bar_editors(&self) -> crate::top_bar_presence::EditorAccess {
        crate::top_bar_presence::EditorAccess::default()
    }
    /// `workspace.openPreferredEditor`: open the workspace in the remembered editor
    /// (`workspaces:openInEditor`).
    fn open_preferred_editor(&mut self, _tx: &mut Tx) {}
    /// `Choose editor`: show the editor menu. Wave 2 draws it from the same editor list.
    fn open_editor_menu(&mut self, _tx: &mut Tx) {}
    /// Whether the chat title menu offers "Duplicate chat" (false by default so v0.1 goldens keep 2 items).
    fn can_duplicate_chat(&self) -> bool {
        false
    }
    /// Why "Duplicate chat" is disabled right now (`forkDisabledReason` in `chat-pane.tsx`).
    fn duplicate_disabled_reason(&self) -> Option<String> {
        None
    }
    /// Duplicates the open chat (`Duplicate chat`).
    fn duplicate_chat(&mut self, _tx: &mut Tx) {}
    /// Fork lineage of the open chat: `(source_chat_id, source_title)`.
    fn forked_from(&self) -> Option<(String, String)> {
        None
    }
    /// Navigates back to the fork's source chat.
    fn open_fork_source(&mut self, _source_chat_id: &str, _tx: &mut Tx) {}
    /// The open chat's lead: its [`started_by_label`] and the lead's path, `None` once it is gone.
    fn started_by_chat(&self) -> Option<(String, Option<String>)> {
        None
    }
    /// Navigates to the lead chat or Bot that started this one.
    fn open_started_by_chat(&mut self, _lead_path: &str, _tx: &mut Tx) {}
    /// When `Some`, the workspace chip with a folder becomes an interactive menu button.
    fn workspace_chip_menu_info(&self) -> Option<WorkspaceChipMenuInfo> {
        None
    }
    /// Runs an item picked from the workspace chip dropdown menu.
    fn workspace_chip_action(&mut self, _action: WorkspaceChipAction, _tx: &mut Tx) {}
    /// When `Some`, the chat top bar renders the trailing workspace tool buttons (Quick View,
    /// Terminal, Changes/Browser/Files, More workspace tools, Environment).
    fn top_bar_tools(&self) -> Option<TopBarTools> {
        None
    }
    /// Width of the docked Environment panel laid out beside the chat column (0 when it is not
    /// docked). The header sits in that narrower column, so its container queries (`[data-toolbar]`
    /// `chat-toolbar`) measure the column, not the window.
    fn docked_right_panel_width(&self) -> f32 {
        0.0
    }
    /// The design chat column while design mode is on. The header then lets its title shrink to
    /// nothing and folds Quick View and Terminal into "More workspace tools" when it is tight.
    fn design_header(&self) -> Option<DesignHeader> {
        None
    }
    /// Controls of the host's own before the workspace tools (`leading`). What they show belongs in
    /// [`Self::top_bar_stamp_extra`].
    fn top_bar_leading(&self) -> Option<El> {
        None
    }
    fn toggle_quick_view(&mut self, _tx: &mut Tx) {}
    fn toggle_terminal(&mut self, _tx: &mut Tx) {}
    fn toggle_environment(&mut self, _tx: &mut Tx) {}
    fn activate_workspace_tool(&mut self, _tab: TopBarToolTab, _tx: &mut Tx) {}
    fn open_workspace_tool_from_menu(&mut self, _tab: TopBarToolTab, _tx: &mut Tx) {}
    /// Extra host-owned state folded into the chat top bar's `rune::region_with` structural stamp.
    fn top_bar_stamp_extra(&self) -> u64 {
        0
    }
}

/// Both halves of the chat shell.
pub trait ShellHost: SidebarHost + ChatTopBarHost {}
impl<T: SidebarHost + ChatTopBarHost> ShellHost for T {}
