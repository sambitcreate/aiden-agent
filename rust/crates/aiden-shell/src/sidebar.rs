//! The chat sidebar (TS `chat-sidebar.tsx`, `ui.tsx` `Sidebar`): the 52 pt drag band, Search
//! chats…, the primary nav, the Workspaces outline (groups that expand to four chats and Show n
//! more, per-group New chat and ••• menu, Organize and Add workspace menus) or the Recent
//! sections, the multi-selection bar, and the footer's Settings row.
//!
//! The list is one roving Tab stop with typeahead; ⌘-click and Shift select chats; a removed
//! focused chat hands focus to the one that took its place. Sections render as virtual rows,
//! so a long history builds only what is on screen.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_shell_core::sidebar::{
    COLLAPSED_WORKSPACE_CHAT_LIMIT, ChatMenuItem, DropPlacement, GroupMenuInput, GroupMenuItem,
    NO_WORKSPACE_GROUP_LABEL, SidebarChatSummary, SidebarDisplayOptions, SidebarOrganizeInput, SidebarProjectSort,
    SidebarView, SidebarWorkspace, can_move_project_key, group_menu_items, group_new_chat_label, latest_project_chat,
    local_sidebar_project_key, local_sidebar_projects, move_project_key, move_project_key_to, no_workspace_home,
    organize_sidebar, show_more_label, sidebar_group_workspace_id, visible_project_chats,
};
use aiden_theme::WorkspacePathFormat;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, MenuTone};
use aiden_ui::components::shell::edge_faded;
use aiden_ui::focus::RING_REACH;
use aiden_ui::pal::CLEAR;
use aiden_ui::shape::ShapeExt;
use rune::{
    Cx, Drag, El, FileDialogOptions, GrowthSpec, Key, Mods, Phase, ScrollSpec, Tx, col, el, icon, row, text, text_input,
};

use crate::chat_row::{ChatRow, RowAction, RowFocus, RowMenu, chat_row_context, list_item};
use crate::focus_recovery::Recovery;
use crate::held_modifier_reveal::{
    complete_held_modifier_set, held_modifiers, keyboard_platform, tracked_modifiers_from_sets,
};
use crate::host::{LoadState, OpenMenu, ShellDialog, ShellUi, ShellUiAccess, SidebarChat, SidebarHost};
use crate::look::{HEADER_BAND, Look, sidebar_surface};
use crate::menus::{MenuSelect, SubmenuWiring, open_menu, shell_menu, shell_menu_nested, sidebar_placement};
use crate::organize_menu::{OrganizeChoice, machine_entries, organize_entries};
use crate::parts::{GroupDrag, inline_state, section_header, section_header_with_accessory, selection_bar};
use crate::primary_nav::PrimaryNav;
use crate::roving::{Arrival, RovingAction, RovingItem};
use crate::row_menus::{TriageMenu, inbox_action_entry, inbox_triage_entries, remote_chat_row_menu};

mod blocks;
mod scope_names;
use blocks::{SidebarBlock, machine_badges, resolve_drop_target};
use scope_names::{ScopeNames, scope_name};

/// The sidebar's key (`data-focus-region="sidebar"`).
pub const SIDEBAR_KEY: &str = "sidebar";
/// The search field.
pub const SEARCH_KEY: &str = "sidebar-search";
/// The roving chat list.
pub const LIST_KEY: &str = "sidebar-list";
pub const INBOX_VIEW_KEY: &str = "sidebar-inbox-view";
/// The Organize and Add workspace triggers.
pub const ORGANIZE_KEY: &str = "sidebar-organize";
pub const ADD_WORKSPACE_KEY: &str = "sidebar-add-workspace";
/// The menus' keys.
pub const ORGANIZE_MENU: &str = "organize-menu";
pub const ADD_WORKSPACE_MENU_KEY: &str = "add-workspace-menu";
pub const GROUP_MENU: &str = "workspace-menu";
pub const ROW_MENU: &str = "chat-menu";
/// Where the pointer opened a row's context menu.
const ROW_MENU_POINT: &str = "chat-menu-point";
/// The Settings and Profile rows.
pub const SETTINGS_KEY: &str = "sidebar-settings";
pub const PROFILE_KEY: &str = "sidebar-profile";
/// Design mode's scoped list (`data-sidebar-scope-list`), its All workspaces row, its workspace
/// heading, and the row that scopes the full list again (`data-sidebar-restore-scope`).
pub const SCOPE_LIST_KEY: &str = "sidebar-scope-list";
pub const SCOPE_BACK_KEY: &str = "sidebar-scope-back";
pub const SCOPE_HEADING_KEY: &str = "sidebar-scope-heading";
pub const SCOPE_RESTORE_KEY: &str = "sidebar-restore-scope";

/// Sentinel `workspace_id` for Bot summary rows projected into `SidebarData.chats` for the Inbox.
pub const SIDEBAR_BOT_WORKSPACE_ID: &str = "__aiden_bot__";

fn open_bot_id_from_pathname(pathname: &str) -> Option<&str> {
    let rest = pathname.strip_prefix("/bots/")?.trim_matches('/');
    if rest.is_empty() || rest == "new" {
        return None;
    }
    if let Some((id, sub)) = rest.split_once('/') {
        return (sub == "chat" && !id.is_empty()).then_some(id);
    }
    Some(rest)
}

/// A chat row's key.
pub fn chat_key(id: &str) -> String {
    format!("chat-{id}")
}
/// A draft row's key.
pub fn draft_key(id: &str) -> String {
    format!("draft-{id}")
}
/// A workspace group header's key.
pub fn group_key(workspace_id: &str) -> String {
    format!("ws-{workspace_id}")
}

/// The chat a row key names.
pub fn chat_of(key: &str) -> Option<&str> {
    key.strip_prefix("chat-")
        .or_else(|| key.strip_prefix("draft-"))
        .or_else(|| key.strip_prefix("inbox-row-btn-local:"))
        .or_else(|| key.strip_prefix("inbox-row-btn-").filter(|k| k.starts_with("remote:")))
}

/// A row's Inbox key: a paired computer's chat is named by its host-qualified key already.
fn inbox_key(chat: &SidebarChat) -> String {
    use aiden_shell_core::sidebar::organize::{LOCAL_SIDEBAR_HOST_ID, project_order_key};
    if chat.remote.is_some() { chat.id.clone() } else { project_order_key(LOCAL_SIDEBAR_HOST_ID, &chat.id) }
}

/// One workspace group as the outline draws it.
#[derive(Clone, Debug)]
pub struct GroupModel {
    pub workspace: SidebarWorkspace,
    pub project_key: String,
    pub chats_group: bool,
    pub name: String,
    pub expanded: bool,
    pub drafts: Vec<SidebarChat>,
    pub chats: Vec<SidebarChat>,
    pub total: usize,
    pub hidden: usize,
    pub latest: Option<String>,
    pub can_move: (bool, bool),
    /// A paired computer's workspace (TS `isRemoteSidebarProject(primary)`); `workspace.id` is
    /// then its host-qualified key.
    pub remote: Option<crate::host::SidebarRemoteProject>,
    /// The machines a cross-machine group spans (TS `MachineBadges`); empty for one machine.
    pub machine_labels: Vec<String>,
}

/// One Recent section.
#[derive(Clone, Debug)]
pub struct SectionModel {
    pub id: String,
    pub label: String,
    pub chats: Vec<SidebarChat>,
}

/// What the list shows besides groups and sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListState {
    Loading,
    Error,
    NoMatches,
    Empty,
}

/// The sidebar, organized: what the view draws and what keys and handlers act on.
#[derive(Clone, Debug)]
pub struct SidebarModel {
    pub view: SidebarView,
    pub searching: bool,
    pub groups: Vec<GroupModel>,
    pub sections: Vec<SectionModel>,
    /// Computed Inbox view when `view == SidebarView::Inbox`.
    pub inbox: Option<crate::inbox_view::ComputedInboxView>,
    pub state: Option<ListState>,
    /// Every roving row, in order.
    pub rows: Vec<RovingItem>,
    /// Selectable chat ids, in display order.
    pub selectable: Vec<String>,
    /// ⌘-number hints by chat id.
    pub hints: BTreeMap<String, String>,
    pub project_order: Vec<String>,
    /// Design mode's one workspace, with every matching chat, while the list is scoped to it.
    pub scope: Option<GroupModel>,
    /// The workspace name "Show only …" offers back, after All workspaces.
    pub restore_scope: Option<String>,
}

/// TS `scopedLocalSidebar` over the sidebar's own rows: the workspace `scope` shows and its
/// group's id, or `None` while it is unregistered or has no saved chats.
fn scoped_workspace(data: &crate::host::SidebarData, scope: Option<String>) -> Option<(String, SidebarWorkspace)> {
    let scope = scope.filter(|s| !s.is_empty())?;
    if !data.workspaces.iter().any(|w| w.id == scope) {
        return None;
    }
    let group = sidebar_group_workspace_id(&scope, &data.workspaces);
    let workspace = data.workspaces.iter().find(|w| w.id == group)?.clone();
    data.chats
        .iter()
        .any(|c| {
            !c.draft
                && c.workspace_id != SIDEBAR_BOT_WORKSPACE_ID
                && sidebar_group_workspace_id(&c.workspace_id, &data.workspaces) == group
        })
        .then_some((group, workspace))
}

/// Convert `SidebarData`'s local chats and Bot summaries into `InboxEntry` items for `aiden_shell::inbox_view`.
fn inbox_entries_for_sidebar(
    data: &crate::host::SidebarData,
    host: aiden_ui::platform::Host,
) -> Vec<aiden_shell_core::inbox::InboxEntry> {
    use std::collections::HashMap;

    use aiden_shared::chat_row_state::ChatRowState;
    use aiden_shell_core::inbox::{
        ChatPendingAttention, InboxBotInput, InboxEntry, InboxEntrySource, InboxSignals, InboxWorkspace,
        apply_triage_signals, bot_inbox_rows, index_workspaces_by_id, local_machine_label,
    };
    use aiden_shell_core::sidebar::organize::{LOCAL_SIDEBAR_HOST_ID, project_order_key};

    let workspaces: Vec<InboxWorkspace> = data
        .workspaces
        .iter()
        .map(|w| InboxWorkspace { id: w.id.clone(), name: w.name.clone(), no_workspace: w.no_workspace })
        .collect();
    let by_id = index_workspaces_by_id(&workspaces);
    let platform = (host == aiden_ui::platform::Host::MacOs).then_some("darwin");
    let host_label = local_machine_label(platform).to_owned();

    let mut entries: Vec<InboxEntry> = data
        .chats
        .iter()
        .filter(|c| !c.draft && c.workspace_id != SIDEBAR_BOT_WORKSPACE_ID)
        .map(|c| {
            let project = by_id
                .get(c.workspace_id.as_str())
                .map(|ws| if ws.no_workspace { NO_WORKSPACE_GROUP_LABEL.to_owned() } else { ws.name.clone() })
                .unwrap_or_else(|| NO_WORKSPACE_GROUP_LABEL.to_owned());
            let pending = match c.state {
                ChatRowState::NeedsApproval => Some(ChatPendingAttention {
                    chat_id: c.id.clone(),
                    kind: "approval".to_owned(),
                    summary: c.attention_summary.clone().unwrap_or_default(),
                    since: c.attention_since,
                    run_started_at: c.run_started_at,
                    count: 1,
                }),
                ChatRowState::NeedsInput => Some(ChatPendingAttention {
                    chat_id: c.id.clone(),
                    kind: "question".to_owned(),
                    summary: c.attention_summary.clone().unwrap_or_default(),
                    since: c.attention_since,
                    run_started_at: c.run_started_at,
                    count: 1,
                }),
                _ => c.attention.map(|att| ChatPendingAttention {
                    chat_id: c.id.clone(),
                    kind: att.as_str().to_owned(),
                    summary: c.attention_summary.clone().unwrap_or_default(),
                    since: c.attention_since,
                    run_started_at: c.run_started_at,
                    count: 1,
                }),
            };
            let mut signals = InboxSignals {
                row_state: c.state,
                unread: c.unread,
                failed: c.failed,
                attention: c.attention,
                is_open: data.open_chat.as_deref() == Some(c.id.as_str()),
                host_online: true,
                updated_at: c.last_activity_at,
                last_assistant_at: c.last_assistant_at,
                last_assistant_message_id: None,
                attention_since: c.attention_since,
                run_started_at: c.run_started_at,
                pinned_at: None,
                done_at: None,
                snoozed_until: None,
            };
            apply_triage_signals(&mut signals, c.triage.as_ref());
            InboxEntry {
                key: project_order_key(LOCAL_SIDEBAR_HOST_ID, &c.id),
                title: c.title.clone(),
                project,
                host_id: LOCAL_SIDEBAR_HOST_ID.to_owned(),
                host_label: host_label.clone(),
                pending,
                source: InboxEntrySource::Local { chat_id: c.id.clone() },
                signals,
            }
        })
        .collect();

    let mut bot_inputs = Vec::new();
    let mut bot_unread: HashMap<&str, bool> = HashMap::new();
    for c in data.chats.iter().filter(|c| !c.draft && c.workspace_id == SIDEBAR_BOT_WORKSPACE_ID) {
        let state_kind = if c.failed {
            Some("failed".to_owned())
        } else if c.state == ChatRowState::Working {
            Some("running".to_owned())
        } else {
            Some("idle".to_owned())
        };
        let needs_you = matches!(c.state, ChatRowState::NeedsInput | ChatRowState::NeedsApproval);
        bot_unread.insert(c.id.as_str(), c.unread);
        bot_inputs.push(InboxBotInput {
            bot_id: c.id.clone(),
            name: c.title.clone(),
            state_kind,
            activity_at: c.last_activity_at,
            needs_you,
            last_reply_at: c.last_assistant_at,
        });
    }
    if !bot_inputs.is_empty() {
        let open_bot_id = open_bot_id_from_pathname(&data.pathname);
        let bot_rows = bot_inbox_rows(platform, &bot_inputs, open_bot_id, |bot_id, _| {
            bot_unread.get(bot_id).copied().unwrap_or(false)
        });
        entries.extend(bot_rows.listed);
    }

    entries
}

#[allow(clippy::too_many_arguments)]
fn compute_inbox_for_sidebar(
    state: &mut crate::inbox_view::InboxViewState,
    data: &crate::host::SidebarData,
    remote: Option<&crate::host::SidebarRemoteRows>,
    search: &str,
    host: aiden_ui::platform::Host,
    overlay_open: bool,
    show_all_earlier: bool,
    working_collapsed: bool,
    reduce_motion: bool,
) -> crate::inbox_view::ComputedInboxView {
    use std::collections::{HashMap, HashSet};

    use aiden_shell_core::inbox::{InboxEntrySource, filter_inbox_entries, remote_inbox_entries};
    use aiden_shell_core::sidebar::organize::{LOCAL_SIDEBAR_HOST_ID, project_order_key};

    let searching = !search.trim().is_empty();
    state.overlay_open = overlay_open;
    state.show_all_earlier = show_all_earlier;
    state.working_collapsed = working_collapsed;
    let mut all_entries = inbox_entries_for_sidebar(data, host);
    let open_remote = remote.and_then(|r| r.open_key.as_deref());
    if let Some(remote) = remote {
        let mut entries = remote_inbox_entries(&remote.inbox, &remote.inbox_hosts, |_, _| false, |_| None);
        for entry in &mut entries {
            entry.signals.is_open = open_remote == Some(entry.key.as_str());
        }
        all_entries.extend(entries);
    }
    let present: HashSet<String> = all_entries.iter().map(|e| e.key.clone()).collect();
    let machine_filter = remote.map_or_else(|| "all".to_owned(), |r| r.machines.filter.as_str().to_string());
    let mut filtered = filter_inbox_entries(&all_entries, search, &machine_filter);
    if remote.is_some_and(|r| !r.inbox_hosts.is_empty()) {
        // With paired computers every row says which one it lives on.
        for entry in &mut filtered {
            entry.project = format!("{} · {}", entry.project, entry.host_label);
        }
    }
    let active_key = open_bot_id_from_pathname(&data.pathname)
        .map(aiden_shell_core::inbox::bot_inbox_key)
        .or_else(|| open_remote.map(str::to_owned))
        .or_else(|| data.open_chat.as_deref().map(|id| project_order_key(LOCAL_SIDEBAR_HOST_ID, id)));
    let mut computed = state.compute(
        &filtered,
        &HashMap::new(),
        Some(&present),
        searching,
        if remote.is_some() { &machine_filter } else { "local" },
        active_key.as_deref(),
        data.now,
        data.utc_offset_ms,
        data.clock_format,
        true,
        reduce_motion,
    );
    // Only a computer that takes Mark read offers a row's action.
    let can_mark_read = |key: &str| {
        remote.is_some_and(|r| {
            r.chats.iter().any(|c| c.id == key && c.remote.as_ref().is_some_and(|chat| chat.can_mark_read))
        })
    };
    let sections = [
        &mut computed.needs_you,
        &mut computed.pinned,
        &mut computed.updates,
        &mut computed.earlier,
        &mut computed.working,
    ];
    for row in sections.into_iter().flatten() {
        if matches!(row.entry.source, InboxEntrySource::Remote { .. }) && !can_mark_read(&row.key) {
            row.action = None;
        }
    }
    computed
}

/// Commit one frame of `InboxViewState` (freeze, 400 ms Needs-you leave debounce, shortcut order).
/// Returns the next debounce check timestamp (ms), if any, so the app can schedule a wakeup.
pub fn sync_inbox_view<H: SidebarHost>(h: &mut H) -> Option<f64> {
    if h.ui().view != SidebarView::Inbox {
        return None;
    }
    let data = h.sidebar().clone();
    let remote = h.remote_sidebar().cloned();
    let search = h.ui().search.text.clone();
    let host = h.ui().host;
    let overlay_open = h.ui().overlay_open();
    let show_all_earlier = h.ui().inbox_show_all_earlier;
    let working_collapsed = h.ui().inbox_working_collapsed;
    let reduce_motion = h.ui().appearance.as_ref().is_some_and(|a| a.reduce_motion);
    let ui = h.ui_mut();
    let computed = compute_inbox_for_sidebar(
        &mut ui.inbox_state,
        &data,
        remote.as_ref(),
        &search,
        host,
        overlay_open,
        show_all_earlier,
        working_collapsed,
        reduce_motion,
    );
    ui.inbox_frozen = computed.frozen;
    ui.inbox_last_active_order =
        ui.inbox_state.last_active_order.iter().filter_map(|k| k.strip_prefix("local:").map(str::to_owned)).collect();
    computed.next_check_at
}

impl SidebarModel {
    /// Organizes `h`'s chats as the sidebar shows them now.
    pub fn of<H: SidebarHost>(h: &H) -> Self {
        let data = h.sidebar();
        let ui = h.ui();
        let search = ui.search.text.clone();
        let searching = !search.trim().is_empty();
        // Paired computers' rows join this computer's before organizing (TS `combineSidebarRows`
        // then `organizeSidebar`); the machine filter may hide this computer's.
        // A scope is a project on this computer, so paired computers' rows stay out of it, and it is
        // one project's chats whatever view the person keeps.
        let scope = scoped_workspace(data, h.scope_workspace_id());
        let restore_scope = if scope.is_none() {
            scoped_workspace(data, h.restorable_scope_workspace_id()).map(|(_, w)| scope_name(&w, &data.workspaces))
        } else {
            None
        };
        let view = if scope.is_some() { SidebarView::Projects } else { ui.view };
        let remote = h.remote_sidebar().filter(|_| scope.is_none());
        let show_local = remote.is_none_or(|r| r.show_local);
        let mut projects = if show_local { local_sidebar_projects(&data.workspaces) } else { Vec::new() };
        let remote_projects: BTreeMap<&str, &crate::host::SidebarRemoteProject> =
            remote.map(|r| r.projects.iter().map(|p| (p.key.as_str(), p)).collect()).unwrap_or_default();
        if let Some(r) = remote {
            projects.extend(r.projects.iter().map(|p| aiden_shell_core::sidebar::SidebarProjectSummary {
                key: p.key.clone(),
                name: p.name.clone(),
                search_text: p.search_text.clone(),
                created_at: p.created_at,
                last_activity_at: p.last_activity_at,
                data: SidebarWorkspace {
                    id: p.key.clone(),
                    name: p.name.clone(),
                    folder_path: None,
                    worktree_branch: None,
                    no_workspace: false,
                    created_at: p.created_at.unwrap_or(0.0),
                    updated_at: p.last_activity_at.unwrap_or(0.0),
                },
            }));
        }
        let (drafts, saved): (Vec<&SidebarChat>, Vec<&SidebarChat>) = if show_local {
            data.chats.iter().filter(|c| c.workspace_id != SIDEBAR_BOT_WORKSPACE_ID).partition(|c| c.draft)
        } else {
            (Vec::new(), Vec::new())
        };
        let no_ws_home = no_workspace_home(&data.workspaces).map(|w| w.id.as_str());
        let no_ws_ids: HashSet<&str> = if no_ws_home.is_some() {
            data.workspaces.iter().filter(|w| w.no_workspace).map(|w| w.id.as_str()).collect()
        } else {
            HashSet::new()
        };
        let in_scope = |c: &SidebarChat| {
            let id = no_ws_home.filter(|_| no_ws_ids.contains(c.workspace_id.as_str())).unwrap_or(&c.workspace_id);
            scope.as_ref().is_none_or(|(group, _)| id == *group)
        };
        if let Some((group, _)) = &scope {
            projects.retain(|p| p.data.id == *group);
        }
        let mut summaries: Vec<SidebarChatSummary<SidebarChat>> = saved
            .iter()
            .filter(|c| in_scope(c))
            .map(|c| {
                let id = no_ws_home.filter(|_| no_ws_ids.contains(c.workspace_id.as_str())).unwrap_or(&c.workspace_id);
                SidebarChatSummary {
                    key: c.id.clone(),
                    project_key: local_sidebar_project_key(id),
                    title: c.title.clone(),
                    created_at: Some(c.created_at),
                    last_activity_at: Some(c.last_activity_at),
                    data: (*c).clone(),
                }
            })
            .collect();
        if let Some(r) = remote {
            // A paired computer's chat names its (possibly merged) group's key in `workspace_id`.
            summaries.extend(r.chats.iter().map(|c| SidebarChatSummary {
                key: c.id.clone(),
                project_key: c.workspace_id.clone(),
                title: c.title.clone(),
                created_at: Some(c.created_at),
                last_activity_at: Some(c.last_activity_at),
                data: c.clone(),
            }));
        }
        let open_remote = remote.and_then(|r| r.open_key.as_deref());
        let is_open = |c: &SidebarChat| {
            if c.remote.is_some() {
                open_remote == Some(c.id.as_str())
            } else {
                data.open_chat.as_deref() == Some(c.id.as_str())
            }
        };
        let organized = organize_sidebar(&SidebarOrganizeInput {
            projects: &projects,
            chats: &summaries,
            search: &search,
            view,
            chat_sort: ui.chat_sort,
            project_sort: ui.project_sort,
            project_order: &ui.project_order,
            now: data.now,
            utc_offset_ms: data.utc_offset_ms,
        });
        let expanded = |p: &aiden_shell_core::sidebar::SidebarProjectSummary<SidebarWorkspace>| {
            if remote_projects.contains_key(p.key.as_str()) {
                ui.expanded_remote.contains(&p.key)
            } else {
                ui.expanded.contains(&p.data.id)
            }
        };
        let revealed = |p: &aiden_shell_core::sidebar::SidebarProjectSummary<SidebarWorkspace>| {
            if remote_projects.contains_key(p.key.as_str()) {
                ui.revealed_remote.contains(&p.key)
            } else {
                ui.revealed.contains(&p.data.id)
            }
        };
        let options = SidebarDisplayOptions {
            search: &search,
            is_expanded: &expanded,
            is_fully_revealed: &revealed,
            collapsed_chat_limit: COLLAPSED_WORKSPACE_CHAT_LIMIT,
        };
        let open = data.open_chat.as_deref();
        let mut rows = Vec::new();
        let mut selectable = Vec::new();
        let mut groups = Vec::new();
        let mut sections = Vec::new();
        let mut inbox = None;
        let manual = ui.project_sort == SidebarProjectSort::Manual;
        let mut scope_group = None;
        if let Some((group, workspace)) = &scope {
            rows.push(RovingItem::new(SCOPE_BACK_KEY, "All workspaces"));
            let scope_drafts: Vec<SidebarChat> =
                drafts.iter().filter(|d| d.workspace_id == *group).map(|d| (*d).clone()).collect();
            let chats: Vec<SidebarChat> = organized
                .project_groups
                .first()
                .map(|g| g.chats.iter().map(|c| c.data.clone()).collect())
                .unwrap_or_default();
            for d in &scope_drafts {
                rows.push(RovingItem::new(draft_key(&d.id), "New chat").current(open == Some(d.id.as_str())));
            }
            for c in &chats {
                rows.push(RovingItem::new(chat_key(&c.id), c.title.clone()).current(is_open(c)));
                selectable.push(c.id.clone());
            }
            let scoped = GroupModel {
                project_key: local_sidebar_project_key(group),
                can_move: (false, false),
                latest: chats.first().map(|c| c.id.clone()),
                total: chats.len(),
                name: scope_name(workspace, &data.workspaces),
                chats_group: workspace.no_workspace,
                workspace: workspace.clone(),
                expanded: true,
                drafts: scope_drafts,
                chats,
                hidden: 0,
                machine_labels: Vec::new(),
                remote: None,
            };
            groups.push(scoped.clone());
            scope_group = Some(scoped);
        } else if view == SidebarView::Projects {
            let names = ScopeNames::of(&data.workspaces);
            for g in &organized.project_groups {
                let ws = g.project.data.clone();
                let remote_project = remote_projects.get(g.project.key.as_str()).map(|p| (*p).clone());
                let chats_group = ws.no_workspace;
                let name = if remote_project.is_some() { ws.name.clone() } else { names.name(&ws) };
                let is_expanded = searching
                    || if remote_project.is_some() {
                        ui.expanded_remote.contains(&g.project.key)
                    } else {
                        ui.expanded.contains(&ws.id)
                    };
                let header = group_key(&ws.id);
                // Typeahead matches the visible text: the group's name.
                rows.push(RovingItem::new(header.clone(), name.clone()).expanded(is_expanded));
                let group_drafts: Vec<SidebarChat> =
                    drafts.iter().filter(|d| d.workspace_id == ws.id).map(|d| (*d).clone()).collect();
                let visible: Vec<SidebarChat> =
                    visible_project_chats(g, &options).iter().map(|c| c.data.clone()).collect();
                let hidden = if is_expanded { g.chats.len() - visible.len() } else { 0 };
                if is_expanded {
                    for d in &group_drafts {
                        rows.push(
                            RovingItem::new(draft_key(&d.id), "New chat")
                                .current(open == Some(d.id.as_str()))
                                .in_folder(header.clone()),
                        );
                    }
                    for c in &visible {
                        rows.push(
                            RovingItem::new(chat_key(&c.id), c.title.clone())
                                .current(is_open(c))
                                .in_folder(header.clone()),
                        );
                        if c.remote.is_none() {
                            selectable.push(c.id.clone());
                        }
                    }
                    if g.chats.is_empty() && group_drafts.is_empty() {
                        // A paired computer's empty workspace says "No chats yet" (disabled).
                        let label = if remote_project.is_some() { "No chats yet" } else { "New chat" };
                        rows.push(RovingItem::new(format!("{header}-new-chat"), label).in_folder(header.clone()));
                    }
                    if hidden > 0 {
                        rows.push(
                            RovingItem::new(format!("{header}-show-more"), show_more_label(hidden))
                                .in_folder(header.clone()),
                        );
                    }
                }
                groups.push(GroupModel {
                    project_key: g.project.key.clone(),
                    can_move: (
                        manual && !searching && can_move_project_key(&organized.project_order, &g.project.key, -1),
                        manual && !searching && can_move_project_key(&organized.project_order, &g.project.key, 1),
                    ),
                    latest: latest_project_chat(g).map(|c| c.key.clone()),
                    total: g.chats.len(),
                    workspace: ws,
                    chats_group,
                    name,
                    expanded: is_expanded,
                    drafts: group_drafts,
                    chats: visible,
                    hidden,
                    machine_labels: remote
                        .and_then(|r| r.machine_labels.get(&g.project.key))
                        .cloned()
                        .unwrap_or_default(),
                    remote: remote_project,
                });
            }
        } else if view == SidebarView::Inbox {
            use crate::inbox_view::inbox_row_button_key;
            use aiden_shell_core::inbox::{INBOX_SECTIONS, InboxEntrySource};

            let by_id: BTreeMap<&str, &SidebarChat> = saved.iter().map(|c| (c.id.as_str(), *c)).collect();
            let reduce_motion = ui.appearance.as_ref().is_some_and(|a| a.reduce_motion);
            let mut state_clone = ui.inbox_state.clone();
            let computed = compute_inbox_for_sidebar(
                &mut state_clone,
                data,
                remote,
                &search,
                ui.host,
                ui.overlay_open(),
                ui.inbox_show_all_earlier,
                ui.inbox_working_collapsed,
                reduce_motion,
            );
            for sec in INBOX_SECTIONS {
                let sec_rows = computed.section(sec);
                if sec_rows.is_empty() {
                    continue;
                }
                let chats: Vec<SidebarChat> = sec_rows
                    .iter()
                    .filter_map(|r| match &r.entry.source {
                        InboxEntrySource::Local { chat_id } => by_id.get(chat_id.as_str()).map(|c| (*c).clone()),
                        InboxEntrySource::Remote { .. } => {
                            remote.and_then(|rs| rs.chats.iter().find(|c| c.id == r.key)).cloned()
                        }
                        _ => None,
                    })
                    .collect();
                if !chats.is_empty() {
                    sections.push(SectionModel { id: sec.as_str().to_owned(), label: sec.label().to_owned(), chats });
                }
                if sec != aiden_shell_core::inbox::InboxSection::Working || !ui.inbox_working_collapsed {
                    let open_bot_id = open_bot_id_from_pathname(&data.pathname);
                    for r in sec_rows {
                        let is_open = match &r.entry.source {
                            InboxEntrySource::Local { chat_id } => open == Some(chat_id.as_str()),
                            InboxEntrySource::Bot { bot_id, .. } => open_bot_id == Some(bot_id.as_str()),
                            InboxEntrySource::Remote { .. } => {
                                remote.and_then(|rs| rs.open_key.as_deref()) == Some(r.key.as_str())
                            }
                            InboxEntrySource::RemoteBot { .. } => false,
                        };
                        rows.push(
                            RovingItem::new(inbox_row_button_key(&r.key), r.entry.title.clone()).current(is_open),
                        );
                    }
                }
            }
            selectable =
                computed.shortcut_keys.iter().filter_map(|k| k.strip_prefix("local:").map(str::to_owned)).collect();
            inbox = Some(computed);
        } else {
            for s in &organized.chat_sections {
                let chats: Vec<SidebarChat> = s.chats.iter().map(|c| c.data.clone()).collect();
                for c in &chats {
                    rows.push(RovingItem::new(chat_key(&c.id), c.title.clone()).current(is_open(c)));
                    if c.remote.is_none() {
                        selectable.push(c.id.clone());
                    }
                }
                sections.push(SectionModel { id: s.id.clone(), label: s.label.clone(), chats });
            }
        }
        let empty = if view == SidebarView::Projects { groups.is_empty() } else { sections.is_empty() };
        let state = match data.load {
            _ if scope_group.is_some() => None,
            LoadState::Loading => Some(ListState::Loading),
            LoadState::Error => Some(ListState::Error),
            // Inbox renders its own empty / no-matches states inside `[data-inbox-view]`.
            LoadState::Ready if view == SidebarView::Inbox => None,
            LoadState::Ready if empty && searching => Some(ListState::NoMatches),
            LoadState::Ready if empty => Some(ListState::Empty),
            LoadState::Ready => None,
        };
        if state.is_some() {
            rows.clear();
            selectable.clear();
            groups.clear();
            sections.clear();
            inbox = None;
        }
        if restore_scope.is_some() {
            rows.insert(0, RovingItem::new(SCOPE_RESTORE_KEY, "Show only"));
        }
        let hints = selectable
            .iter()
            .take(9)
            .enumerate()
            .map(|(i, id)| {
                (
                    id.clone(),
                    if ui.host == aiden_ui::platform::Host::MacOs {
                        format!("⌘{}", i + 1)
                    } else {
                        format!("Ctrl+{}", i + 1)
                    },
                )
            })
            .collect();
        Self {
            view,
            searching,
            groups,
            sections,
            inbox,
            state,
            rows,
            selectable,
            hints,
            project_order: organized.project_order,
            scope: scope_group,
            restore_scope,
        }
    }

    /// The roving rows' keys.
    pub fn row_keys(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.key.clone()).collect()
    }

    fn chat(&self, id: &str) -> Option<&SidebarChat> {
        self.groups
            .iter()
            .flat_map(|g| g.chats.iter().chain(g.drafts.iter()))
            .chain(self.sections.iter().flat_map(|s| s.chats.iter()))
            .find(|c| c.id == id)
    }
}

/// After the chats change: drops selected chats that left, and moves focus off a focused row
/// that left to the row that took its place (TS `watchFocusRecovery`).
pub fn sync_rows<H: SidebarHost>(s: &mut H, tx: &mut Tx) {
    let model = SidebarModel::of(s);
    let keys = model.row_keys();
    let stop = s.ui().roving.stop(&model.rows).map(str::to_owned);
    let focus_lost = tx.focused().is_none_or(|f| f.starts_with("chat-") && !keys.iter().any(|k| k == f));
    let ui = s.ui_mut();
    ui.selection.retain(&model.selectable);
    match ui.recovery.rows_changed(&keys, focus_lost, stop.as_deref()) {
        Some(Recovery::Row(key)) => tx.focus(key, tx.focus_visible()),
        Some(Recovery::Container) => tx.focus(LIST_KEY, false),
        None => {}
    }
    ui.last_rows = keys;
}

fn toggle_group<H: SidebarHost>(s: &mut H, workspace_id: &str) {
    // A paired computer's workspace expands in memory only (TS `toggleRemoteProject`).
    if s.remote_sidebar().is_some_and(|r| r.projects.iter().any(|p| p.key == workspace_id)) {
        let ui = s.ui_mut();
        if !ui.expanded_remote.remove(workspace_id) {
            ui.expanded_remote.insert(workspace_id.to_owned());
        }
        return;
    }
    let ui = s.ui_mut();
    if !ui.expanded.remove(workspace_id) {
        ui.expanded.insert(workspace_id.to_owned());
    }
    let ids: Vec<String> = ui.expanded.iter().cloned().collect();
    s.persist("aiden-agent.sidebar.v1:expandedWorkspaceIds", ids.join(","));
}

/// Delay before holding Command (Ctrl on Linux) reveals `⌘1-9` chat hints (400 ms per W2-4).
pub use crate::held_modifier_reveal::SHORTCUT_REVEAL_DELAY_MS;

/// Updates the shortcut reveal timer when held modifier flags change (TS `useHeldModifierReveal`
/// over the `chat.jump.N` bindings). Uses [`crate::held_modifier_reveal::HeldModifierReveal`] so
/// rapid chords stay zero-dirty until the 400 ms keycap actually appears.
pub fn modifiers_changed<H: ShellUiAccess>(s: &mut H, mods: Mods, tx: &mut Tx) {
    let now_ms = tx.clock() * 1000.0;
    let ui = s.ui_mut();
    let tracked = tracked_modifiers_from_sets(&ui.shortcut_reveal_sets);
    let held = held_modifiers(mods, keyboard_platform(ui.host), &tracked);
    let complete = complete_held_modifier_set(&held, &ui.shortcut_reveal_sets);
    let update = ui.shortcut_reveal.on_modifiers(complete, now_ms);
    ui.sync_shortcut_reveal_fields();
    if let Some(delay_ms) = update.wake_in_ms {
        tx.wake_at(tx.clock() + delay_ms / 1000.0);
    }
}

/// Disarms the shortcut-hint reveal and hides the hints (the window blurred or went off screen).
pub fn cancel_shortcut_reveal<H: ShellUiAccess>(s: &mut H) {
    let ui = s.ui_mut();
    ui.shortcut_reveal.cancel();
    ui.sync_shortcut_reveal_fields();
}

/// Advances the held-Command shortcut reveal timer on poll. Returns `true` when hints appear.
pub fn tick_shortcut_reveal<H: ShellUiAccess>(s: &mut H, now_ms: f64) -> bool {
    let ui = s.ui_mut();
    let revealed = ui.shortcut_reveal.tick(now_ms);
    ui.sync_shortcut_reveal_fields();
    revealed
}

type DeletePayload = (Vec<(String, String)>, Option<String>);

fn delete_payload<H: SidebarHost>(s: &H, ids: &[String]) -> Option<DeletePayload> {
    let chats: Vec<(String, String)> = ids
        .iter()
        .filter_map(|id| s.sidebar().chats.iter().find(|c| &c.id == id).map(|c| (c.id.clone(), c.title.clone())))
        .collect();
    if chats.is_empty() {
        return None;
    }
    let model = SidebarModel::of(s);
    let keys = model.row_keys();
    let removed: BTreeSet<&str> = chats.iter().map(|(id, _)| id.as_str()).collect();
    let removed_keys: Vec<String> = removed.iter().map(|id| chat_key(id)).collect();
    let removed_set: BTreeSet<&str> = removed_keys.iter().map(String::as_str).collect();
    let return_to = crate::focus_recovery::focus_after_removal(&keys, &removed_set, |_| true).map(str::to_owned);
    Some((chats, return_to))
}

/// Opens the delete confirmation for `ids` (one chat, or the selection).
pub fn confirm_delete<H: SidebarHost>(s: &mut H, ids: &[String], opener: Option<&str>) {
    let Some((chats, return_to)) = delete_payload(s, ids) else { return };
    s.ui_mut().open_dialog(ShellDialog::Delete { chats, return_to }, opener);
}

/// Opens the delete confirmation for `ids` and focuses Cancel for keyboard-only flows.
pub fn open_delete<H: SidebarHost>(s: &mut H, ids: &[String], opener: Option<&str>, tx: &mut Tx) {
    let Some((chats, return_to)) = delete_payload(s, ids) else { return };
    crate::dialogs::open_delete(s, chats, return_to, opener, tx);
}

fn chat_menu_entries(chat_id: &str, title: &str, apple: Option<&crate::host::AppleRenameState>) -> Vec<MenuEntry> {
    let _ = title;
    // React's `DropdownMenuItem` / `ContextMenuItem` discard their `icon` prop, so chat-row menu
    // items (`chat-sidebar.tsx`, `inbox-triage-menu.tsx`) draw no leading icon.
    let renaming_this = apple.is_some_and(|state| state.renaming_chat_id.as_deref() == Some(chat_id));
    let mut entries = vec![MenuEntry::Item(MenuItem::new("rename", "Rename").disabled(renaming_this))];
    if let Some(apple) = apple {
        let label = if renaming_this { "Renaming with Apple…" } else { "Rename with Apple" };
        let mut item =
            MenuItem::new("rename-with-apple", label).disabled(!apple.ready || apple.renaming_chat_id.is_some());
        if !apple.ready {
            item = item
                .detail(if apple.checking { "Checking…" } else { "Unavailable" })
                .help(format!("Rename with Apple. {}", apple.detail));
        }
        entries.push(MenuEntry::Item(item));
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(MenuItem::new("delete", "Delete").tone(MenuTone::Red).disabled(renaming_this)));
    entries
}

/// The chat menu's actions (TS `CHAT_MENU`).
pub fn chat_menu_item(id: &str) -> Option<ChatMenuItem> {
    match id {
        "rename" => Some(ChatMenuItem::Rename),
        "delete" => Some(ChatMenuItem::Delete),
        _ => None,
    }
}

fn group_item_id(item: GroupMenuItem) -> &'static str {
    match item {
        GroupMenuItem::NewChat => "new-chat",
        GroupMenuItem::WorkspaceSettings => "settings",
        GroupMenuItem::OpenLatestChat => "open-latest",
        GroupMenuItem::ShowInFileManager => "reveal",
        GroupMenuItem::Remove => "remove",
        GroupMenuItem::MoveUp => "move-up",
        GroupMenuItem::MoveDown => "move-down",
    }
}

fn group_item_of(id: &str) -> Option<GroupMenuItem> {
    [
        GroupMenuItem::NewChat,
        GroupMenuItem::WorkspaceSettings,
        GroupMenuItem::OpenLatestChat,
        GroupMenuItem::ShowInFileManager,
        GroupMenuItem::Remove,
        GroupMenuItem::MoveUp,
        GroupMenuItem::MoveDown,
    ]
    .into_iter()
    .find(|i| group_item_id(*i) == id)
}

/// A workspace group's ••• menu (TS `chat-sidebar.tsx` group actions).
pub fn group_menu_entries(g: &GroupModel, workspaces: usize, manual: bool) -> Vec<MenuEntry> {
    let items = group_menu_items(GroupMenuInput {
        chats_group: g.chats_group,
        has_chats: g.total > 0,
        has_folder: g.workspace.folder_path.is_some(),
        manual: false,
        can_move: g.can_move,
    });
    let mut out = Vec::new();
    for item in items {
        if item != GroupMenuItem::Remove {
            out.push(MenuEntry::Item(MenuItem::new(group_item_id(item), item.label())));
        }
    }
    if manual {
        out.push(MenuEntry::Separator);
        out.push(MenuEntry::Item(
            MenuItem::new(group_item_id(GroupMenuItem::MoveUp), GroupMenuItem::MoveUp.label()).disabled(!g.can_move.0),
        ));
        out.push(MenuEntry::Item(
            MenuItem::new(group_item_id(GroupMenuItem::MoveDown), GroupMenuItem::MoveDown.label())
                .disabled(!g.can_move.1),
        ));
    }
    // The Chats group is a view over hidden folders: nothing to remove; nor is the last workspace.
    if !g.chats_group && workspaces > 1 {
        out.push(MenuEntry::Separator);
        out.push(MenuEntry::Item(
            MenuItem::new("remove", &format!("Remove “{}”", g.workspace.name)).tone(MenuTone::Red),
        ));
    }
    out
}

/// The managed worktree ••• item id ("Delete worktree…").
pub const DELETE_WORKTREE_ITEM: &str = "delete-worktree";

/// A managed worktree's ••• menu: "Delete worktree…" (trash, red) takes Remove's place
/// (`chat-sidebar.tsx`: `workspaces.length > 1 && workspace.managedWorktree`).
fn managed_worktree_menu_entries(entries: &mut [MenuEntry]) {
    for entry in entries.iter_mut() {
        if let MenuEntry::Item(item) = entry
            && item.id == "remove"
        {
            *item = MenuItem::new(DELETE_WORKTREE_ITEM, "Delete worktree…").icon(&lucide::TRASH).tone(MenuTone::Red);
        }
    }
}

fn add_workspace_entries() -> Vec<MenuEntry> {
    aiden_shell_core::sidebar::ADD_WORKSPACE_MENU
        .iter()
        .map(|i| {
            MenuEntry::Item(MenuItem::new(
                match i {
                    aiden_shell_core::sidebar::AddWorkspaceItem::OpenFolder => "open-folder",
                    aiden_shell_core::sidebar::AddWorkspaceItem::NewEmpty => "new-empty",
                },
                i.label(),
            ))
        })
        .collect()
}

/// Open folder as workspace…: the system folder picker, then the host adds the folder.
pub fn open_folder_as_workspace<H: SidebarHost>(tx: &mut Tx) {
    tx.open_folder(
        FileDialogOptions { title: "Open folder as workspace".to_owned(), ..Default::default() },
        |s: &mut H, answer, tx| {
            if let Ok(Some(path)) = answer {
                s.add_workspace_folder(path, tx);
            }
        },
    );
}

/// The row's ••• / context menu opener.
fn row_menu<H: SidebarHost>(id: &str) -> RowMenu<H> {
    let id = id.to_owned();
    Rc::new(move |s: &mut H, keyboard: bool, at: Option<(f32, f32)>, tx: &mut Tx| {
        let first = if keyboard { Some("rename") } else { None };
        open_menu(s, OpenMenu::Row { chat: id.clone(), at }, ROW_MENU, first, keyboard, tx);
    })
}

/// [`row_menu`] for a paired computer's chat, whose menu leads with Open.
fn remote_row_menu<H: SidebarHost>(id: &str) -> RowMenu<H> {
    let id = id.to_owned();
    Rc::new(move |s: &mut H, keyboard: bool, at: Option<(f32, f32)>, tx: &mut Tx| {
        let first = if keyboard { Some("remote-open") } else { None };
        open_menu(s, OpenMenu::Row { chat: id.clone(), at }, ROW_MENU, first, keyboard, tx);
    })
}

/// A press on a chat row: ⌘-click toggles it in the selection, Shift-click selects a range, a
/// plain click or ↩ opens it and clears the selection.
fn row_press<H: SidebarHost>(id: &str, selectable: Rc<Vec<String>>) -> RowAction<H> {
    let id = id.to_owned();
    Rc::new(move |s: &mut H, tx: &mut Tx| {
        let mods = tx.mods();
        let keyboard = tx.focus_visible();
        let focused = tx.focused().and_then(chat_of).map(str::to_owned);
        let ui = s.ui_mut();
        if !keyboard {
            ui.roving.pointer_down();
        }
        if mods.cmd && !keyboard {
            ui.mark_shortcut_reveal_picked();
            ui.selection.toggle(&id);
            return;
        }
        if mods.shift && !keyboard {
            let anchor = focused.or_else(|| s.sidebar().open_chat.clone());
            s.ui_mut().selection.extend(&selectable, &id, anchor.as_deref());
            return;
        }
        ui.selection.clear();
        s.open_chat(&id, tx);
    })
}

fn row_focus<H: SidebarHost>(key: &str, rows: Rc<Vec<String>>) -> crate::chat_row::RowFocus<H> {
    let key = key.to_owned();
    Rc::new(move |s: &mut H, on: bool, tx: &mut Tx| {
        if on {
            let modality = tx.focus_visible().then_some(Arrival::Keyboard);
            let ui = s.ui_mut();
            ui.roving.focus_in(&key, modality);
            ui.recovery.focus_in(&key, &rows);
        }
    })
}

/// A chat's row.
fn chat_row_el<H: SidebarHost>(
    h: &H,
    model: &SidebarModel,
    chat: &SidebarChat,
    indented: bool,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
    if let Some(remote) = &chat.remote {
        return remote_chat_row_el(h, model, chat, remote, indented, tab_stop, shared, look);
    }
    let data = h.sidebar();
    let ui = h.ui();
    let key = if chat.draft { draft_key(&chat.id) } else { chat_key(&chat.id) };
    let selected = data.open_chat.as_deref() == Some(chat.id.as_str());
    let open: RowAction<H> = if chat.draft {
        let id = chat.id.clone();
        Rc::new(move |s: &mut H, tx: &mut Tx| s.open_chat(&id, tx))
    } else {
        row_press::<H>(&chat.id, shared.selectable.clone())
    };
    let mut r = ChatRow::<H>::new(key.clone(), chat.title.clone(), open);
    r.state = chat.state;
    r.unread = chat.unread;
    r.failed = chat.failed;
    r.selected = selected;
    r.indented = indented;
    r.busy = chat.busy;
    r.draft = chat.draft;
    r.forked_from = chat.forked_from.clone();
    r.started_by_chat = chat.started_by_chat.clone();
    r.context = if model.view == SidebarView::Inbox {
        let status = match chat.state {
            aiden_shared::chat_row_state::ChatRowState::NeedsApproval => Some("Approval"),
            aiden_shared::chat_row_state::ChatRowState::NeedsInput => Some("Question"),
            _ => None,
        };
        status.map(|label| (text(label).font(look.t.small).color(look.p.text3), vec![label.to_owned()]))
    } else {
        chat_row_context(&key, chat.worktree_branch.as_deref(), chat.pull_request.as_ref(), look)
    };
    r.shortcut_hint = model.hints.get(&chat.id).cloned();
    r.shortcuts_revealed = ui.shortcuts_revealed;
    r.in_selection = ui.selection.contains(&chat.id);
    r.tab_stop = tab_stop == Some(key.as_str());
    r.mark_time = ui.mark_time;
    r.reveal = h.sidebar_title_reveal().filter(|reveal| reveal.chat_id == chat.id).cloned();
    r.on_focus = Some(row_focus::<H>(&key, shared.keys.clone()));
    r.hot = ui.row_hot(&key);
    r.on_hover = Some(crate::hover_preview::row_hover::<H>(&chat.id, &key));
    r.on_focus_within = Some(row_hot::<H>(&key, |ui| &mut ui.focused_row));
    if !chat.draft {
        r.menu = Some(row_menu::<H>(&chat.id));
        r.menu_open = matches!(&ui.menu, Some(OpenMenu::Row { chat: c, .. } | OpenMenu::InboxSnooze { chat: c, .. }) if *c == chat.id);
    }
    r.build(look)
}

/// A paired computer's chat (TS `renderRemoteChatRow`): the same row, its host's globe marker,
/// a secondary title while the host is offline, and Open on press.
#[allow(clippy::too_many_arguments, reason = "the row's parts, as chat_row_el")]
fn remote_chat_row_el<H: SidebarHost>(
    h: &H,
    model: &SidebarModel,
    chat: &SidebarChat,
    remote: &crate::host::SidebarRemoteChatRef,
    indented: bool,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
    let ui = h.ui();
    let key = chat_key(&chat.id);
    let open: RowAction<H> = {
        let (host_id, chat_id) = (remote.host_id.clone(), remote.chat_id.clone());
        Rc::new(move |s: &mut H, tx: &mut Tx| {
            s.ui_mut().selection.clear();
            s.open_remote_chat(&host_id, &chat_id, tx);
        })
    };
    let mut r = ChatRow::<H>::new(key.clone(), chat.title.clone(), open);
    r.state = chat.state;
    r.unread = chat.unread;
    r.failed = chat.failed;
    r.selected = h.remote_sidebar().and_then(|rs| rs.open_key.as_deref()) == Some(chat.id.as_str());
    r.indented = indented;
    r.remote = Some((remote.host_label.clone(), remote.stale));
    r.shortcut_hint = model.hints.get(&chat.id).cloned();
    r.shortcuts_revealed = ui.shortcuts_revealed;
    r.tab_stop = tab_stop == Some(key.as_str());
    r.mark_time = ui.mark_time;
    r.on_focus = Some(row_focus::<H>(&key, shared.keys.clone()));
    r.hot = ui.row_hot(&key);
    r.on_hover = Some(crate::hover_preview::row_hover::<H>(&chat.id, &key));
    r.on_focus_within = Some(row_hot::<H>(&key, |ui| &mut ui.focused_row));
    r.menu = Some(remote_row_menu::<H>(&chat.id));
    r.menu_open = matches!(&ui.menu, Some(OpenMenu::Row { chat: c, .. }) if *c == chat.id);
    r.build(look)
}

/// A workspace that lives only on a paired computer (TS `renderRemoteProjectGroup`): its rows are
/// last-known while the computer is unreachable, and nothing here changes the computer's data.
#[allow(clippy::too_many_arguments, reason = "a group's parts, as group_el")]
fn remote_group_el<H: SidebarHost>(
    h: &H,
    model: &SidebarModel,
    g: &GroupModel,
    remote: &crate::host::SidebarRemoteProject,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
    let ui = h.ui();
    let p = &look.p;
    let project_key = g.project_key.clone();
    let key = group_key(&g.workspace.id);
    let head_key = format!("{key}-head");
    let head_hot = ui.focused_row.as_deref() == Some(head_key.as_str());
    let own_tab = if tab_stop == Some(key.as_str()) { 0 } else { -1 };
    let accessible_name =
        format!("{}, on {}{}", g.name, remote.host_label, if remote.stale { ", offline" } else { "" });
    let menu_open = ui.menu_open(&OpenMenu::Group(g.workspace.id.clone()));
    let more = {
        let ws = g.workspace.id.clone();
        Button::<H>::new(format!("{key}-more"), format!("Actions for {accessible_name}"))
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::ELLIPSIS)
            .icon_only()
            .expanded(menu_open)
            .on_press(move |s: &mut H, tx| {
                let keyboard = tx.focus_visible();
                open_menu(s, OpenMenu::Group(ws.clone()), GROUP_MENU, Some("open-latest"), keyboard, tx);
            })
            .build(&look.p, &look.t)
            .press_on_return()
            .has_popup(rune::HasPopup::Menu)
            .tab_index(own_tab)
    };
    let more = if menu_open || head_hot { more.opacity(1.0) } else { more.group_opacity(0.0, 1.0) };
    let mut rows = Vec::new();
    for c in &g.chats {
        rows.push(chat_row_el(h, model, c, true, tab_stop, shared, look));
    }
    if g.total == 0 {
        let empty_key = format!("{key}-new-chat");
        rows.push(
            list_item::<H>(
                &empty_key,
                "No chats yet",
                None,
                false,
                true,
                Some(36.0),
                true,
                Rc::new(|_: &mut H, _: &mut Tx| {}),
                look,
            )
            .tab_index(if tab_stop == Some(empty_key.as_str()) { 0 } else { -1 }),
        );
    }
    if g.hidden > 0 {
        let more_key = format!("{key}-show-more");
        let pk = project_key.clone();
        rows.push(
            list_item::<H>(
                &more_key,
                &show_more_label(g.hidden),
                None,
                false,
                false,
                Some(36.0),
                true,
                Rc::new(move |s: &mut H, _tx: &mut Tx| {
                    s.ui_mut().revealed_remote.insert(pk.clone());
                }),
                look,
            )
            .tab_index(if tab_stop == Some(more_key.as_str()) { 0 } else { -1 }),
        );
    }
    let toggle: RowAction<H> = {
        let pk = project_key.clone();
        Rc::new(move |s: &mut H, _tx: &mut Tx| toggle_group(s, &pk))
    };
    // `flex min-w-0 flex-col`: the name (secondary while offline), `branch ·` and the host in
    // `text-small text-tertiary`, then the machine badges of a cross-machine group.
    let mut subtitle = row().key(format!("{key}-host")).min_w(0.0).items_center().gap(4.0);
    if let Some(branch) = &remote.branch_name {
        subtitle = subtitle.child(text(format!("{branch} ·")).font(look.t.small).color(p.text3).truncate());
    }
    subtitle = subtitle.child(text(remote.host_label.clone()).font(look.t.small).color(p.text3).truncate().min_w(0.0));
    let mut label = col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(g.name.clone())
                .font(look.t.regular)
                .color(if remote.stale { p.text2 } else { p.text })
                .truncate()
                .w_full()
                .min_w(0.0),
        )
        .child(subtitle);
    if let Some(badges) = machine_badges(&key, &g.machine_labels, look) {
        label = label.child(badges);
    }
    row_group_with_focus(
        &key,
        g.expanded,
        &lucide::FOLDER,
        &g.name,
        None,
        &accessible_name,
        tab_stop == Some(key.as_str()),
        toggle,
        Some(row().items_center().gap(2.0).child(more)),
        rows,
        None,
        None,
        row_hot::<H>(&head_key, |ui| &mut ui.focused_row),
        Some(label),
        look,
    )
}

/// Tracks the hovered or focused chat row in `slot`: set while `on`, cleared only when this row
/// still holds it (a leave can arrive after the next row's enter).
fn row_hot<H: SidebarHost>(key: &str, slot: fn(&mut ShellUi) -> &mut Option<String>) -> RowFocus<H> {
    let key = key.to_owned();
    Rc::new(move |s: &mut H, on: bool, _tx: &mut Tx| {
        let held = slot(s.ui_mut());
        if on {
            *held = Some(key.clone());
        } else if held.as_deref() == Some(key.as_str()) {
            *held = None;
        }
    })
}

/// What every row's handlers share.
struct Shared {
    selectable: Rc<Vec<String>>,
    keys: Rc<Vec<String>>,
    group_rects: Rc<Vec<(String, [f32; 4])>>,
    project_order: Rc<Vec<String>>,
    path_widths: Rc<HashMap<String, f32>>,
}

fn manual_drag_enabled(ui: &ShellUi, model: &SidebarModel) -> bool {
    ui.project_sort == SidebarProjectSort::Manual && !model.searching
}

fn group_el<H: SidebarHost>(
    h: &H,
    model: &SidebarModel,
    g: &GroupModel,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
    if let Some(remote) = &g.remote {
        return remote_group_el(h, model, g, remote, tab_stop, shared, look);
    }
    let data = h.sidebar();
    let ui = h.ui();
    let key = group_key(&g.workspace.id);
    let head_key = format!("{key}-head");
    let head_hot = ui.focused_row.as_deref() == Some(head_key.as_str());
    let blocked = data.settings_blocked.is_some();
    let ws = g.workspace.id.clone();
    let new_label = group_new_chat_label(&g.name, g.chats_group);
    // A row's own buttons sit beside the list's Tab stop only on that row.
    let own_tab = if tab_stop == Some(key.as_str()) { 0 } else { -1 };
    let new_chat = {
        let ws = ws.clone();
        let el = Button::<H>::new(format!("{key}-new"), new_label.clone())
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .icon_only()
            .disabled(blocked)
            .on_press(move |s: &mut H, tx| s.new_chat(Some(&ws), tx))
            .build(&look.p, &look.t)
            .press_on_return()
            .tab_index(own_tab);
        if head_hot { el.opacity(1.0) } else { el.group_opacity(0.0, 1.0) }
    };
    let menu_open = ui.menu_open(&OpenMenu::Group(ws.clone()));
    let more_label = format!("Actions for {}", group_accessible_name(h, g));
    let more = {
        let ws = ws.clone();
        Button::<H>::new(format!("{key}-more"), more_label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::ELLIPSIS)
            .icon_only()
            .expanded(menu_open)
            .on_press(move |s: &mut H, tx| {
                let keyboard = tx.focus_visible();
                open_menu(s, OpenMenu::Group(ws.clone()), GROUP_MENU, Some("new-chat"), keyboard, tx);
            })
            .build(&look.p, &look.t)
            .press_on_return()
            .has_popup(rune::HasPopup::Menu)
            .tab_index(own_tab)
    };
    let more = if menu_open || head_hot { more.opacity(1.0) } else { more.group_opacity(0.0, 1.0) };
    let actions = row().items_center().gap(2.0).child(new_chat).child(more);
    let mut rows = Vec::new();
    for d in &g.drafts {
        rows.push(chat_row_el(h, model, d, true, tab_stop, shared, look));
    }
    for c in &g.chats {
        rows.push(chat_row_el(h, model, c, true, tab_stop, shared, look));
    }
    if g.total == 0 && g.drafts.is_empty() {
        let ws = ws.clone();
        rows.push(
            list_item::<H>(
                &format!("{key}-new-chat"),
                "New chat",
                Some((&lucide::SQUARE_PEN, 18.0)),
                false,
                blocked,
                Some(36.0),
                true,
                Rc::new(move |s: &mut H, tx: &mut Tx| s.new_chat(Some(&ws), tx)),
                look,
            )
            .tab_index(if tab_stop == Some(format!("{key}-new-chat").as_str()) { 0 } else { -1 }),
        );
    }
    if g.hidden > 0 {
        let ws = ws.clone();
        let more_key = format!("{key}-show-more");
        rows.push(
            list_item::<H>(
                &more_key,
                &show_more_label(g.hidden),
                None,
                false,
                false,
                Some(36.0),
                true,
                Rc::new(move |s: &mut H, _tx: &mut Tx| {
                    s.ui_mut().revealed.insert(ws.clone());
                }),
                look,
            )
            .tab_index(if tab_stop == Some(more_key.as_str()) { 0 } else { -1 }),
        );
    }
    let toggle: RowAction<H> = {
        let ws = ws.clone();
        Rc::new(move |s: &mut H, _tx: &mut Tx| toggle_group(s, &ws))
    };
    let manual_drag = manual_drag_enabled(ui, model);
    let drop_indicator =
        ui.project_drop_target.as_ref().filter(|(k, _)| *k == g.project_key).map(|(_, placement)| *placement);
    let self_y = manual_drag
        .then(|| shared.group_rects.iter().find(|(k, _)| *k == g.project_key).map(|(_, r)| r[1]))
        .flatten()
        .unwrap_or(0.0);
    let on_drag: Option<GroupDrag<H>> = manual_drag.then(|| {
        let project_key = g.project_key.clone();
        let rects = shared.group_rects.clone();
        let order = shared.project_order.clone();
        Rc::new(move |s: &mut H, drag: &mut Drag, _tx: &mut Tx| match drag.phase {
            Phase::Down => {
                drag.data = self_y + drag.start_y;
                let ui = s.ui_mut();
                ui.dragging_project = Some(project_key.clone());
                ui.project_drop_target = None;
            }
            Phase::Move => {
                let pointer_y = drag.data + drag.dy;
                s.ui_mut().project_drop_target = resolve_drop_target(&rects, &project_key, pointer_y);
            }
            Phase::Up => {
                let cancelled = drag.cancelled();
                let target = s.ui().project_drop_target.clone();
                if !cancelled
                    && let Some((target_key, placement)) = target
                    && target_key != project_key
                {
                    let next = move_project_key_to(&order, &project_key, &target_key, placement);
                    s.persist("aiden-agent.sidebar.v1:projectOrder", next.join(","));
                    s.ui_mut().project_order = next;
                }
                let ui = s.ui_mut();
                ui.dragging_project = None;
                ui.project_drop_target = None;
            }
        }) as GroupDrag<H>
    });
    let glyph = if g.chats_group { &lucide::MESSAGE_CIRCLE } else { &lucide::FOLDER };
    let path_format = (!g.chats_group).then(|| h.workspace_path_format()).flatten();
    let folder_path = g.workspace.folder_path.as_deref().filter(|p| !p.is_empty());
    let (secondary, accessible_name) = match (path_format, folder_path) {
        (Some(format), Some(folder)) => {
            let path_key = format!("{key}-path");
            let char_width = (look.t.small.size * 0.45).max(1.0);
            let budget = shared
                .path_widths
                .get(&path_key)
                .map_or(24, |&w| ((w.max(0.0) / char_width).floor() as usize).clamp(24, 512));
            let branch = g.workspace.worktree_branch.as_deref().map(|b| format!("{b} · ")).unwrap_or_default();
            let budget = budget.saturating_sub(branch.chars().count()).max(16);
            let visual_path = format!("{branch}{}", format_workspace_path(folder, format, budget));
            (Some((path_key, visual_path, folder.to_owned())), group_accessible_name(h, g))
        }
        _ if g.chats_group || g.remote.is_some() => (None, g.name.clone()),
        // Paths are hidden: a worktree still shows its branch, and a folderless workspace says so.
        _ => match workspace_secondary_label(&g.workspace, false, WorkspacePathFormat::Middle) {
            label if label.is_empty() => (None, g.name.clone()),
            label => (Some((format!("{key}-path"), label.clone(), label)), group_accessible_name(h, g)),
        },
    };
    let group_el = row_group_with_focus(
        &key,
        g.expanded,
        glyph,
        &g.name,
        secondary.as_ref().map(|(k, v, full)| (k.as_str(), v.as_str(), full.as_str())),
        &accessible_name,
        tab_stop == Some(key.as_str()),
        toggle,
        Some(actions),
        rows,
        drop_indicator,
        on_drag,
        row_hot::<H>(&head_key, |ui| &mut ui.focused_row),
        None,
        look,
    );
    group_el.on_focus_within_change({
        let key = key.clone();
        let keys = shared.keys.clone();
        move |s: &mut H, on: bool, tx: &mut Tx| {
            if on && tx.focused() == Some(key.as_str()) {
                let modality = tx.focus_visible().then_some(Arrival::Keyboard);
                let ui = s.ui_mut();
                ui.roving.focus_in(&key, modality);
                ui.recovery.focus_in(&key, &keys);
            }
        }
    })
}

/// A roving row that changes the scope (`SidebarListItem data-roving-item text-secondary`).
fn scope_row<H: SidebarHost>(
    key: &'static str,
    title: &str,
    glyph: &'static rune::Icon,
    press: RowAction<H>,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
    let focus = row_focus::<H>(key, shared.keys.clone());
    list_item::<H>(key, title, Some((glyph, 18.0)), false, false, None, true, press, look)
        .tab_index(if tab_stop == Some(key) { 0 } else { -1 })
        .on_focus_change(move |s: &mut H, on, tx| focus(s, on, tx))
}

/// Design mode's sidebar (TS `renderScopedProject`): All workspaces, then the one workspace's
/// heading, drawn like its row in the full list, and every chat in it.
fn scoped_list<H: SidebarHost>(
    h: &H,
    cx: &Cx<H>,
    model: &SidebarModel,
    scope: &GroupModel,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
    let p = &look.p;
    let back = scope_row(
        SCOPE_BACK_KEY,
        "All workspaces",
        &lucide::CHEVRON_LEFT,
        Rc::new(|s: &mut H, tx: &mut Tx| s.clear_sidebar_scope(tx)),
        tab_stop,
        shared,
        look,
    );
    let name = text(scope.name.clone()).font(look.t.regular).color(p.text).truncate().w_full().min_w(0.0);
    let mut titles = col().grow(1.0).min_w(0.0).child(
        row().key(SCOPE_HEADING_KEY).role("heading").level(2).label(scope.name.clone()).w_full().min_w(0.0).child(name),
    );
    let folder = scope.workspace.folder_path.as_deref().filter(|f| !f.is_empty() && !scope.chats_group);
    if let Some(folder) = folder {
        let format = h.workspace_path_format().unwrap_or(WorkspacePathFormat::Middle);
        let path_key = format!("{SCOPE_HEADING_KEY}-path");
        let char_width = (look.t.small.size * 0.45).max(1.0);
        let budget =
            cx.window_layout(&path_key).map_or(24, |r| ((r[2].max(0.0) / char_width).floor() as usize).clamp(24, 512));
        titles = titles.child(
            text(match scope.workspace.worktree_branch.as_deref() {
                Some(branch) => format!("{branch} · {}", format_workspace_path(folder, format, budget)),
                None => format_workspace_path(folder, format, budget),
            })
            .key(path_key)
            .font(look.t.small)
            .color(p.text3)
            .truncate()
            .w_full()
            .min_w(0.0)
            .help(folder.to_owned()),
        );
    }
    let glyph = if scope.chats_group { &lucide::MESSAGE_CIRCLE } else { &lucide::FOLDER };
    let heading = row()
        .w_full()
        .min_h(36.0)
        .min_w(0.0)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        .child(icon(glyph, 18.0).color(p.text2).a11y_hidden())
        .child(titles);
    let mut chats = col().w_full().gap(2.0).child(heading);
    for chat in scope.drafts.iter().chain(&scope.chats) {
        chats = chats.child(chat_row_el(h, model, chat, false, tab_stop, shared, look));
    }
    if scope.drafts.is_empty() && scope.chats.is_empty() {
        chats = chats.child(inline_state("sidebar-state", "No matches", "Try a different search.", false, look));
    }
    col().key(SCOPE_LIST_KEY).w_full().px(10.0).gap(12.0).child(back).child(chats)
}

#[allow(clippy::too_many_arguments, reason = "a trigger's parts")]
fn menu_trigger_button<H: SidebarHost>(
    key: &str,
    label: &str,
    glyph: &'static rune::Icon,
    menu: OpenMenu,
    menu_key: &'static str,
    first: &'static str,
    look: &Look,
    open: bool,
) -> El {
    Button::<H>::new(key.to_owned(), label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .expanded(open)
        .on_press(move |s: &mut H, tx| {
            let keyboard = tx.focus_visible();
            open_menu(s, menu.clone(), menu_key, Some(first), keyboard, tx);
        })
        .tint(look.p.text3)
        .build(&look.p, &look.t)
        .has_popup(rune::HasPopup::Menu)
}

fn organize_trigger<H: SidebarHost>(h: &H, look: &Look) -> El {
    menu_trigger_button::<H>(
        ORGANIZE_KEY,
        "Organize sidebar",
        &lucide::ELLIPSIS,
        OpenMenu::Organize,
        ORGANIZE_MENU,
        "view-projects",
        look,
        h.ui().menu_open(&OpenMenu::Organize),
    )
}

fn search_field<H: SidebarHost>(h: &H, look: &Look) -> El {
    let p = &look.p;
    let ui = h.ui();
    let fill = if ui.search_focused { p.control } else { p.input };
    let input = text_input(&ui.search, look.t.regular)
        .key(SEARCH_KEY)
        .role("searchbox")
        .label("Search chats…")
        .single_line()
        .placeholder("Search chats…".to_owned(), p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .no_focus_ring()
        .on_edit(|s: &mut H| &mut s.ui_mut().search)
        .on_focus_change(|s: &mut H, on: bool, _tx: &mut Tx| s.ui_mut().search_focused = on)
        .on_key_preview(|s: &mut H, ev, tx| {
            if ev.key == Key::Escape && !s.ui().search.text.is_empty() {
                s.ui_mut().search.clear();
                tx.blur();
                return true;
            }
            false
        });
    el().w_full().px(12.0).pb(12.0).child(
        row()
            .key(format!("{SEARCH_KEY}-field"))
            .w_full()
            .h(32.0)
            .items_center()
            .gap(8.0)
            // `px-2.5` plus the web's 1 pt `border border-transparent`.
            .px(11.0)
            .radius(RADII.pill)
            .fill(fill)
            .hover_fill(if ui.search_focused { p.control } else { p.control.alpha(p.control.a * 0.7) })
            .child(icon(&lucide::SEARCH, 16.0).color(p.text3))
            .child(input),
    )
}

/// The list's keys: ↑ ↓ Home End and typeahead move among rows, → and ← open and close a folder,
/// Shift+↑/↓ extend the selection from the focused chat, Escape clears it.
fn list_keys<H: SidebarHost>(
    rows: Rc<Vec<RovingItem>>,
    selectable: Rc<Vec<String>>,
) -> impl Fn(&mut H, &rune::KeyEvent, &mut Tx) -> bool + 'static {
    move |s: &mut H, ev, tx| {
        let Some(current) = tx.focused().map(str::to_owned) else { return false };
        if !rows.iter().any(|r| r.key == current) {
            return false;
        }
        let open_row_menu = ev.key == Key::ContextMenu
            || (ev.key == Key::Function(10) && ev.mods.shift && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl);
        if open_row_menu
            && let Some(id) = chat_of(&current)
            && !s.sidebar().chats.iter().any(|c| c.id == id && c.draft)
        {
            let remote = s.remote_sidebar().is_some_and(|r| r.chats.iter().any(|c| c.id == id));
            let first = if remote { "remote-open" } else { "rename" };
            open_menu(s, OpenMenu::Row { chat: id.to_owned(), at: None }, ROW_MENU, Some(first), true, tx);
            s.ui_mut().menu_return = Some(current);
            return true;
        }
        if ev.key == Key::Escape && !s.ui().selection.is_empty() {
            s.ui_mut().selection.clear();
            return true;
        }
        if ev.mods.shift && matches!(ev.key, Key::Up | Key::Down) && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl {
            let Some(from) = chat_of(&current).map(str::to_owned) else { return false };
            let Some(i) = selectable.iter().position(|c| *c == from) else { return false };
            let j = if ev.key == Key::Down { (i + 1).min(selectable.len() - 1) } else { i.saturating_sub(1) };
            let to = selectable[j].clone();
            let ui = s.ui_mut();
            ui.selection.extend(&selectable, &to, Some(&from));
            tx.focus(chat_key(&to), true);
            return true;
        }
        let now = tx.clock() * 1000.0;
        match s.ui_mut().roving.key(&rows, &current, ev, false, now) {
            RovingAction::Ignored => false,
            RovingAction::Consumed => true,
            RovingAction::Focus(k) => {
                tx.scroll_into_view(k.clone());
                tx.focus(k, true);
                true
            }
            RovingAction::Toggle(k) => {
                if let Some(ws) = k.strip_prefix("ws-") {
                    toggle_group(s, ws);
                }
                true
            }
        }
    }
}

/// The sidebar: header band, search, nav, the list, the selection bar and the footer.
pub fn sidebar<H: SidebarHost>(h: &H, cx: &Cx<H>, look: &Look) -> El {
    let stamp = crate::region_stamp::sidebar_stamp(h, look);
    rune::region_with(SIDEBAR_KEY, stamp, || sidebar_body(h, cx, look))
}

fn sidebar_body<H: SidebarHost>(h: &H, cx: &Cx<H>, look: &Look) -> El {
    let data = h.sidebar();
    let ui = h.ui();
    let cached = blocks::sidebar_model_cached(h);
    let model = cached.model;
    let rows = cached.rows;
    let tab_stop = ui.roving.stop(&rows).map(str::to_owned);
    let group_rects: Vec<(String, [f32; 4])> = model
        .groups
        .iter()
        // Only a drag in Manual order asks where the other groups are.
        .filter(|_| manual_drag_enabled(ui, &model))
        .filter_map(|g| {
            cx.window_layout(&format!("{}-head", group_key(&g.workspace.id))).map(|r| (g.project_key.clone(), r))
        })
        .collect();
    let path_widths: HashMap<String, f32> = if h.workspace_path_format().is_some() {
        model
            .groups
            .iter()
            .filter(|g| {
                !g.chats_group
                    && g.remote.is_none()
                    && g.workspace.folder_path.as_deref().is_some_and(|p| !p.is_empty())
            })
            .filter_map(|g| {
                let k = format!("{}-path", group_key(&g.workspace.id));
                cx.window_layout(&k).map(|r| (k, r[2]))
            })
            .collect()
    } else {
        HashMap::new()
    };
    let shared = Shared {
        selectable: cached.selectable,
        keys: cached.keys,
        group_rects: Rc::new(group_rects),
        project_order: cached.project_order,
        path_widths: Rc::new(path_widths),
    };
    let open_bot_id = open_bot_id_from_pathname(&data.pathname);
    let open_bot_shown_below = model.inbox.as_ref().is_some_and(|computed| {
        open_bot_id.is_some_and(|id| {
            aiden_shell_core::inbox::INBOX_SECTIONS.iter().any(|sec| {
                computed.section(*sec).iter().any(|r| {
                    matches!(&r.entry.source, aiden_shell_core::inbox::InboxEntrySource::Bot { bot_id, .. } if bot_id == id)
                })
            })
        })
    });
    let nav = PrimaryNav::<H> {
        pathname: data.pathname.clone(),
        caps: data.caps,
        new_agent_disabled: data.new_agent_disabled,
        open_bot_shown_below,
        new_chat_in_shortcut: None,
        on_new_agent: Rc::new(|s: &mut H, tx: &mut Tx| s.new_chat(None, tx)),
        on_new_chat_in: data
            .caps
            .new_chat_in
            .then(|| -> RowAction<H> { Rc::new(|s: &mut H, tx: &mut Tx| s.new_chat_in(tx)) }),
        on_navigate: Rc::new(|s: &mut H, path: &str, tx: &mut Tx| s.navigate(path, tx)),
    }
    .build(look);

    // Blocks: the list's virtual rows. Project groups build lazily for mounted rows only.
    let mut blocks: Vec<SidebarBlock> = vec![SidebarBlock::Eager("nav".to_owned(), nav)];
    if let Some(peers_section) = h.peer_hosts_section() {
        blocks.push(SidebarBlock::Eager("peer-hosts".to_owned(), peers_section));
    }
    let header_actions = |with_add: bool| -> El {
        let mut a = row().items_center().gap(2.0).child(organize_trigger(h, look));
        if with_add {
            a = a.child(menu_trigger_button::<H>(
                ADD_WORKSPACE_KEY,
                "Add workspace",
                &lucide::FOLDER_PLUS,
                OpenMenu::AddWorkspace,
                ADD_WORKSPACE_MENU_KEY,
                "open-folder",
                look,
                ui.menu_open(&OpenMenu::AddWorkspace),
            ));
        }
        a
    };
    let list_title = |el: El| el.px(10.0).mb(6.0);
    let state_block = |state: ListState, projects: bool| -> El {
        let (title, description, alert) = match state {
            ListState::Loading => ("Loading chats…", "Reading workspace history.", false),
            ListState::Error => (
                "Chats couldn’t load",
                if projects {
                    "Retry before starting a chat from an empty workspace."
                } else {
                    "Retry to restore workspace history."
                },
                true,
            ),
            ListState::NoMatches => ("No matches", "Try a different search.", false),
            ListState::Empty if projects => {
                ("No workspaces yet", "Add a folder or create an empty workspace to begin.", false)
            }
            ListState::Empty => ("No chats yet", "Start a new conversation to see it here.", false),
        };
        let mut c = col().w_full().gap(4.0).child(inline_state("sidebar-state", title, description, alert, look));
        if state == ListState::Error {
            c = c.child(list_item::<H>(
                "sidebar-retry",
                "Retry",
                None,
                false,
                false,
                None,
                false,
                Rc::new(|s: &mut H, tx: &mut Tx| s.retry_load(tx)),
                look,
            ));
        }
        c
    };
    let mut inbox_working_shelf: Option<El> = None;
    if let Some(name) = &model.restore_scope {
        // Padding, not margin: a virtual row is placed by its own box.
        blocks.push(SidebarBlock::Eager(
            SCOPE_RESTORE_KEY.to_owned(),
            col().w_full().px(10.0).pb(12.0).child(scope_row(
                SCOPE_RESTORE_KEY,
                &format!("Show only {name}"),
                &lucide::FOLDER,
                Rc::new(|s: &mut H, tx: &mut Tx| s.restore_sidebar_scope(tx)),
                tab_stop.as_deref(),
                &shared,
                look,
            )),
        ));
    }
    if let Some(scope) = &model.scope {
        blocks.push(SidebarBlock::Eager(
            SCOPE_LIST_KEY.to_owned(),
            scoped_list(h, cx, &model, scope, tab_stop.as_deref(), &shared, look),
        ));
    } else if model.view == SidebarView::Projects {
        let head = list_title(section_header::<H>(
            "workspaces-header",
            "Workspaces",
            None,
            None,
            Some(header_actions(true)),
            look,
        ));
        match model.state {
            Some(state) => blocks.push(SidebarBlock::Eager(
                "workspaces".to_owned(),
                // `SidebarList > SidebarListGroup` is the list's first child: `first:mt-0`.
                col().w_full().px(10.0).child(head).child(state_block(state, true)),
            )),
            None => {
                blocks.push(SidebarBlock::Eager("workspaces".to_owned(), col().w_full().px(10.0).child(head)));
                for (i, g) in model.groups.iter().enumerate() {
                    blocks.push(SidebarBlock::ProjectGroup(group_key(&g.workspace.id) + "-block", i));
                }
            }
        }
    } else if model.view == SidebarView::Inbox {
        match model.state {
            Some(state) => {
                let head = list_title(section_header_with_accessory::<H>(
                    "inbox-header",
                    "Inbox",
                    None,
                    Some(crate::inbox_view::inbox_beta_badge(look)),
                    None,
                    Some(header_actions(false)),
                    look,
                ));
                blocks.push(SidebarBlock::Eager(
                    "inbox-state".to_owned(),
                    col().key(INBOX_VIEW_KEY).w_full().px(10.0).child(head).child(state_block(state, false)),
                ));
            }
            None => {
                if let Some(computed) = &model.inbox {
                    use crate::inbox_view::{
                        ComputedInboxRow, inbox_row_button_key, inbox_row_el_timed, inbox_view_el_with_shelf_max_height,
                    };
                    use aiden_shell_core::inbox::InboxEntrySource;

                    let visible_keys = Rc::new(computed.visible_row_keys(ui.inbox_working_collapsed));
                    let mark_time = ui.mark_time;
                    let render_row = |item: &ComputedInboxRow| -> El {
                        let is_bot_row = matches!(&item.entry.source, InboxEntrySource::Bot { .. });
                        let remote_host = matches!(&item.entry.source, InboxEntrySource::Remote { .. })
                            .then(|| item.entry.host_id.clone());
                        let chat_id = match &item.entry.source {
                            InboxEntrySource::Local { chat_id } => chat_id.clone(),
                            InboxEntrySource::Remote { chat_id, .. } => chat_id.clone(),
                            InboxEntrySource::Bot { bot_id, .. } | InboxEntrySource::RemoteBot { bot_id, .. } => {
                                bot_id.clone()
                            }
                        };
                        let selected = if is_bot_row {
                            open_bot_id == Some(chat_id.as_str())
                        } else if remote_host.is_some() {
                            h.remote_sidebar().and_then(|r| r.open_key.as_deref()) == Some(item.key.as_str())
                        } else {
                            data.open_chat.as_deref() == Some(chat_id.as_str())
                        };
                        let btn_key = inbox_row_button_key(&item.key);
                        let is_tab_stop = tab_stop.as_deref() == Some(btn_key.as_str());
                        let hint = remote_host.is_none().then(|| model.hints.get(&chat_id)).flatten();
                        let hint = hint.map(String::as_str);
                        let open_key = item.key.clone();
                        let open_id = chat_id.clone();
                        let open_host = remote_host.clone();
                        let on_open: RowAction<H> = Rc::new(move |s: &mut H, tx: &mut Tx| {
                            s.ui_mut().inbox_state.touch_one(&open_key);
                            if is_bot_row {
                                s.navigate(&format!("/bots/{open_id}"), tx);
                            } else if let Some(host_id) = &open_host {
                                s.open_remote_chat(host_id, &open_id, tx);
                            } else {
                                s.open_chat(&open_id, tx);
                            }
                        });
                        let on_action: Option<RowAction<H>> = item.action.map(|_| {
                            let act_key = item.key.clone();
                            let act_id = chat_id.clone();
                            let act_host = remote_host.clone();
                            Rc::new(move |s: &mut H, tx: &mut Tx| {
                                s.ui_mut().inbox_state.touch_one(&act_key);
                                if is_bot_row {
                                    s.navigate(&format!("/__bot-mark-read/{act_id}"), tx);
                                } else if let Some(host_id) = &act_host {
                                    s.mark_remote_chat_read(host_id, &act_id, tx);
                                } else {
                                    s.mark_chat_read(&act_id, tx);
                                }
                            }) as RowAction<H>
                        });
                        // A Bot has no chat menu: Rename, Move and Delete there would name a chat that isn't one.
                        let on_menu: Option<RowMenu<H>> = (!is_bot_row).then(|| {
                            if remote_host.is_some() {
                                remote_row_menu::<H>(&item.key)
                            } else {
                                row_menu::<H>(&chat_id)
                            }
                        });
                        let focus_row_key = item.key.clone();
                        let focus_btn_key = btn_key.clone();
                        let focus_all_keys = shared.keys.clone();
                        let focus_visible = visible_keys.clone();
                        let on_focus: RowFocus<H> = Rc::new(move |s: &mut H, on: bool, tx: &mut Tx| {
                            if on {
                                let modality = tx.focus_visible().then_some(Arrival::Keyboard);
                                let idx = focus_visible.iter().position(|k| k == &focus_row_key).unwrap_or(0);
                                let searching = !s.ui().search.text.trim().is_empty();
                                let ui = s.ui_mut();
                                ui.roving.focus_in(&focus_btn_key, modality);
                                ui.recovery.focus_in(&focus_btn_key, &focus_all_keys);
                                ui.inbox_state.set_row_focused(Some((&focus_row_key, idx)));
                                // `checkFocus`: only keyboard (`:focus-visible`) focus holds the
                                // Inbox in place; a row a pointer clicked does not.
                                ui.inbox_state.focus_inside = modality.is_some();
                                ui.inbox_frozen = ui.inbox_state.is_frozen(searching);
                            }
                        });
                        inbox_row_el_timed::<H>(
                            item,
                            selected,
                            is_tab_stop,
                            hint,
                            ui.shortcuts_revealed,
                            mark_time,
                            on_open,
                            on_action,
                            on_menu,
                            Some(on_focus),
                            look,
                        )
                    };
                    let on_show_more: RowAction<H> = Rc::new(|s: &mut H, _tx: &mut Tx| {
                        let ui = s.ui_mut();
                        ui.inbox_show_all_earlier = true;
                        ui.inbox_state.show_all_earlier = true;
                    });
                    let on_toggle_working: RowAction<H> = Rc::new(|s: &mut H, _tx: &mut Tx| {
                        let ui = s.ui_mut();
                        ui.inbox_working_collapsed = !ui.inbox_working_collapsed;
                        ui.inbox_state.working_collapsed = ui.inbox_working_collapsed;
                    });
                    // `useSidebarHeight`: `Math.round(sidebarHeight * 0.4)` or `40vh`.
                    let sidebar_h =
                        cx.window_layout(SIDEBAR_KEY).map(|r| r[3]).filter(|&h| h > 0.0).unwrap_or(ui.viewport.1);
                    let shelf_max_h = (sidebar_h > 0.0).then(|| (sidebar_h * 0.4).round());
                    let (main_el, shelf) = inbox_view_el_with_shelf_max_height::<H>(
                        computed,
                        model.searching,
                        ui.inbox_working_collapsed,
                        true,
                        shelf_max_h,
                        Some(header_actions(false)),
                        on_show_more,
                        on_toggle_working,
                        &render_row,
                        look,
                    );
                    blocks.push(SidebarBlock::Eager("inbox-view".to_owned(), col().w_full().px(10.0).child(main_el)));
                    inbox_working_shelf = shelf.map(|s| col().w_full().min_h(0.0).px(10.0).pb(6.0).child(s));
                }
            }
        }
    } else {
        match model.state {
            Some(state) => {
                let head = list_title(section_header::<H>(
                    "recent-header",
                    "Recent",
                    None,
                    None,
                    Some(header_actions(false)),
                    look,
                ));
                blocks.push(SidebarBlock::Eager(
                    "recent".to_owned(),
                    col().w_full().px(10.0).child(head).child(state_block(state, false)),
                ));
            }
            None => {
                for (i, s) in model.sections.iter().enumerate() {
                    let actions = (i == 0).then(|| header_actions(false));
                    let head = list_title(section_header::<H>(
                        &format!("section-{}", s.id),
                        &s.label,
                        None,
                        None,
                        actions,
                        look,
                    ));
                    // `SidebarListGroup mt-5 first:mt-0`: sections after the first sit 20 pt lower.
                    // Padding, not margin: a virtual row is placed by its own box, so a root
                    // margin never moves it.
                    let mut c = col()
                        .key(format!("section-{}-block", s.id))
                        .w_full()
                        .pt(if i == 0 { 0.0 } else { 20.0 })
                        .px(10.0)
                        .child(head);
                    let mut rows_col = col().w_full().gap(2.0);
                    for chat in &s.chats {
                        rows_col =
                            rows_col.child(chat_row_el(h, &model, chat, false, tab_stop.as_deref(), &shared, look));
                    }
                    c = c.child(rows_col);
                    blocks.push(SidebarBlock::Eager(format!("section-{}", s.id), c));
                }
            }
        }
    }
    let blocks = Rc::new(blocks);
    let count = blocks.len();
    let key_blocks = blocks.clone();
    let build_blocks = blocks.clone();
    let view = model.view;
    let build_model = model;
    let build_shared = Rc::new(shared);
    let build_tab = Rc::new(tab_stop);
    let build_look = *look;
    let mut list = col()
        .key(LIST_KEY)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .focusable(ui.recovery.container_focusable())
        .tab_index(-1)
        .no_focus_ring();
    if view == SidebarView::Inbox {
        list = list.on_hover_change(move |s: &mut H, entered: bool, _tx: &mut Tx| {
            if entered && s.ui().inbox_state.held.is_none() {
                sync_inbox_view(s);
            }
            let searching = !s.ui().search.text.trim().is_empty();
            let ui = s.ui_mut();
            ui.inbox_state.set_pointer_inside(entered);
            ui.inbox_frozen = ui.inbox_state.is_frozen(searching);
        });
    }
    list = list
        .on_key(list_keys::<H>(rows, build_shared.selectable.clone()))
        .on_focus_within_change({
            let keys = build_shared.keys.clone();
            move |s: &mut H, inside: bool, _tx: &mut Tx| {
                if !inside {
                    let searching = !s.ui().search.text.trim().is_empty();
                    let ui = s.ui_mut();
                    ui.roving.focus_out();
                    ui.recovery.focus_left(&keys);
                    ui.inbox_state.set_row_focused(None);
                    ui.inbox_frozen = ui.inbox_state.is_frozen(searching);
                }
            }
        })
        .child(
            edge_faded(&look.p, col().key(format!("{LIST_KEY}-scroll")).grow(1.0).min_h(0.0).w_full())
                // `-mt-1 pt-1`: room for the first row's focus ring.
                .mt(-RING_REACH)
                .pt(RING_REACH)
                .scroll(ScrollSpec { stick_bottom: false })
                .on_scroll_offset(crate::hover_preview::scroll_suppressor(&ui.hover_preview))
                .child(
                    col()
                        .key(format!("{LIST_KEY}-rows"))
                        .w_full()
                        // `scrollbar-gutter: stable` on the web's list viewport: the thin
                        // scrollbar's 11 pt stay reserved on the inline end, so the rows keep
                        // their width and the centred states keep their centre.
                        .pr(11.0)
                        .pb(12.0)
                        .growth(GrowthSpec::default())
                        .virtual_rows(
                            count,
                            40.0,
                            move |_s: &H, i| {
                                Cow::Owned(key_blocks.get(i).map(|b| b.key().to_owned()).unwrap_or_default())
                            },
                            move |s: &H, i| match build_blocks.get(i) {
                                Some(SidebarBlock::Eager(_, el)) => el.clone(),
                                Some(SidebarBlock::ProjectGroup(_, idx)) => {
                                    build_model.groups.get(*idx).map_or_else(el, |g| {
                                        col().w_full().px(10.0).pt(if *idx == 0 { 0.0 } else { 2.0 }).child(group_el(
                                            s,
                                            &build_model,
                                            g,
                                            build_tab.as_deref(),
                                            &build_shared,
                                            &build_look,
                                        ))
                                    })
                                }
                                None => el(),
                            },
                        ),
                ),
        );
    if let Some(shelf) = inbox_working_shelf {
        list = list.child(shelf);
    }
    if ui.selection.len() >= 2 {
        let ids: Vec<String> = ui.selection.ids.clone();
        list = list.child(selection_bar::<H>(
            ui.selection.len(),
            Rc::new(move |s: &mut H, tx: &mut Tx| open_delete(s, &ids, Some("selection-bar-delete"), tx)),
            Rc::new(|s: &mut H, _tx: &mut Tx| s.ui_mut().selection.clear()),
            look,
        ));
    }
    let blocked = data.settings_blocked.is_some();
    let mut footer = col().key("sidebar-footer").w_full().px(8.0).pb(8.0).gap(2.0);
    // NOTE(S-final3): `<UpdateReadyBanner>` leads the footer, above Profile and Settings.
    if let Some(banner) = h.update_banner() {
        footer = footer.child(banner);
    }
    if data.caps.profile {
        footer = footer.child(list_item::<H>(
            PROFILE_KEY,
            "Profile",
            Some((&lucide::USER_ROUND, 18.0)),
            data.pathname == "/profile",
            blocked,
            None,
            false,
            Rc::new(|s: &mut H, tx: &mut Tx| s.navigate("/profile", tx)),
            look,
        ));
    }
    let settings_item = list_item::<H>(
        SETTINGS_KEY,
        "Settings",
        Some((&lucide::SETTINGS, 18.0)),
        data.pathname == "/settings",
        blocked,
        None,
        false,
        Rc::new(|s: &mut H, tx: &mut Tx| s.navigate("/settings", tx)),
        look,
    );
    if let Some(accessory) = h.remote_connection_accessory() {
        footer = footer.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(2.0)
                .child(settings_item.grow(1.0).min_w(0.0))
                .child(accessory),
        );
    } else {
        footer = footer.child(settings_item);
    }
    if let Some(reason) = &data.settings_blocked {
        footer = footer.help(reason.clone());
    }
    sidebar_surface(col().key(SIDEBAR_KEY).w_full().h_full().min_h(0.0).clip_rounded(0.0), look)
        .child(el().key("sidebar-band").w_full().h(HEADER_BAND).window_drag())
        .child(search_field(h, look))
        .child(list)
        .child(footer)
}

/// The sidebar's open menu, if one of its menus is open.
pub fn sidebar_menu<H: SidebarHost>(h: &H, cx: &Cx<H>, look: &Look) -> Option<El> {
    let ui = h.ui();
    let menu = ui.menu.clone()?;
    let sidebar_right = ui.split.state().rendered_width();
    let vh = ui.viewport.1;
    match menu {
        OpenMenu::Organize => {
            let mut entries = organize_entries(ui.view, ui.chat_sort, ui.project_sort, h.sidebar().caps.inbox);
            if let Some(remote) = h.remote_sidebar() {
                let platform = (ui.host == aiden_ui::platform::Host::MacOs).then_some("darwin");
                let local = aiden_shell_core::inbox::local_machine_label(platform);
                entries.extend(machine_entries(ui.view, &remote.machines, local));
            }
            let select: MenuSelect<H> = Rc::new(|s: &mut H, id: &str, tx: &mut Tx| {
                match OrganizeChoice::parse(id) {
                    Some(OrganizeChoice::View(v)) => {
                        s.ui_mut().view = v;
                        s.persist("aiden-agent.sidebar.v1:view", v.as_str().to_owned());
                    }
                    Some(OrganizeChoice::ChatSort(c)) => {
                        s.ui_mut().chat_sort = c;
                        s.persist("aiden-agent.sidebar.v1:chatSort", c.as_str().to_owned());
                    }
                    Some(OrganizeChoice::ProjectSort(c)) => {
                        if c == SidebarProjectSort::Manual && s.ui().project_order.is_empty() {
                            s.ui_mut().project_order = SidebarModel::of(s).project_order;
                        }
                        s.ui_mut().project_sort = c;
                        s.persist("aiden-agent.sidebar.v1:projectSort", c.as_str().to_owned());
                    }
                    Some(OrganizeChoice::Machines(filter)) => {
                        s.persist("aiden-agent.sidebar.v1:machineFilter", filter.as_str().to_string());
                        s.set_machine_filter(filter);
                    }
                    Some(OrganizeChoice::Grouping(grouping)) => {
                        s.persist("aiden-agent.sidebar.v1:projectGrouping", grouping.as_str().to_owned());
                        s.set_project_grouping(grouping);
                    }
                    None => {}
                }
                tx.return_focus(ORGANIZE_KEY, tx.focus_visible());
            });
            Some(
                shell_menu(
                    h,
                    ORGANIZE_MENU,
                    ORGANIZE_KEY,
                    "Organize sidebar",
                    entries,
                    sidebar_placement(cx.window_layout(ORGANIZE_KEY), sidebar_right, vh),
                    select,
                    look,
                )
                // `contentClassName="w-56"`.
                .w(224.0),
            )
        }
        OpenMenu::AddWorkspace => {
            let select: MenuSelect<H> = Rc::new(|s: &mut H, id: &str, tx: &mut Tx| match id {
                "open-folder" => open_folder_as_workspace::<H>(tx),
                "new-empty" => s.new_empty_workspace(tx),
                _ => {}
            });
            Some(
                shell_menu(
                    h,
                    ADD_WORKSPACE_MENU_KEY,
                    ADD_WORKSPACE_KEY,
                    "Add workspace",
                    add_workspace_entries(),
                    sidebar_placement(cx.window_layout(ADD_WORKSPACE_KEY), sidebar_right, vh),
                    select,
                    look,
                )
                // `contentClassName="w-64"`.
                .w(256.0),
            )
        }
        OpenMenu::Group(ws) => {
            let model = SidebarModel::of(h);
            let g = model.groups.iter().find(|g| g.workspace.id == ws)?.clone();
            let trigger = format!("{}-more", group_key(&ws));
            if let Some(remote) = g.remote.clone() {
                // TS `renderRemoteProjectGroup` actions: Open latest chat, New chat on {host}, and
                // the manual-order move items.
                let manual = ui.project_sort == SidebarProjectSort::Manual;
                let mut entries = vec![
                    MenuEntry::Item(MenuItem::new("open-latest", "Open latest chat").disabled(g.total == 0)),
                    MenuEntry::Item(
                        MenuItem::new("new-remote-chat", &format!("New chat on {}", remote.host_label))
                            .disabled(remote.stale),
                    ),
                ];
                if manual {
                    entries.push(MenuEntry::Separator);
                    entries.push(MenuEntry::Item(
                        MenuItem::new("move-up", GroupMenuItem::MoveUp.label()).disabled(!g.can_move.0),
                    ));
                    entries.push(MenuEntry::Item(
                        MenuItem::new("move-down", GroupMenuItem::MoveDown.label()).disabled(!g.can_move.1),
                    ));
                }
                let order = model.project_order.clone();
                let latest = g.latest.clone();
                let latest_chat = latest.as_deref().and_then(|k| model.chat(k)).and_then(|c| c.remote.clone());
                let accessible_name =
                    format!("{}, on {}{}", g.name, remote.host_label, if remote.stale { ", offline" } else { "" });
                let select: MenuSelect<H> = Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| match id {
                    "open-latest" => {
                        if let Some(c) = &latest_chat {
                            s.open_remote_chat(&c.host_id, &c.chat_id, tx);
                        } else if let Some(local) = &latest {
                            s.open_chat(local, tx);
                        }
                    }
                    "new-remote-chat" => s.new_remote_chat(&remote.host_id, Some(&remote.workspace_id), tx),
                    "move-up" | "move-down" => {
                        let offset = if id == "move-up" { -1 } else { 1 };
                        let next = move_project_key(&order, &g.project_key, offset);
                        s.persist("aiden-agent.sidebar.v1:projectOrder", next.join(","));
                        s.ui_mut().project_order = next;
                    }
                    _ => {}
                });
                return Some(
                    shell_menu(
                        h,
                        GROUP_MENU,
                        &trigger,
                        &format!("Actions for {accessible_name}"),
                        entries,
                        sidebar_placement(cx.window_layout(&trigger), sidebar_right, vh),
                        select,
                        look,
                    )
                    .w(256.0),
                );
            }
            let mut entries =
                group_menu_entries(&g, h.sidebar().workspaces.len(), ui.project_sort == SidebarProjectSort::Manual);
            if h.workspace_is_managed_worktree(&ws) {
                managed_worktree_menu_entries(&mut entries);
            }
            let menu_name = format!("Actions for {}", group_accessible_name(h, &g));
            let order = model.project_order.clone();
            let select: MenuSelect<H> = Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| match group_item_of(id) {
                _ if id == DELETE_WORKTREE_ITEM => s.delete_worktree_requested(&g.workspace.id, tx),
                Some(GroupMenuItem::NewChat) => s.new_chat(Some(&g.workspace.id), tx),
                Some(GroupMenuItem::OpenLatestChat) => {
                    if let Some(latest) = &g.latest {
                        s.open_chat(latest, tx);
                    }
                }
                Some(GroupMenuItem::MoveUp) | Some(GroupMenuItem::MoveDown) => {
                    let offset = if id == "move-up" { -1 } else { 1 };
                    let next = move_project_key(&order, &g.project_key, offset);
                    s.persist("aiden-agent.sidebar.v1:projectOrder", next.join(","));
                    s.ui_mut().project_order = next;
                }
                Some(item) => s.workspace_action(&g.workspace.id, item, tx),
                None => {}
            });
            Some(
                shell_menu(
                    h,
                    GROUP_MENU,
                    &trigger,
                    &menu_name,
                    entries,
                    sidebar_placement(cx.window_layout(&trigger), sidebar_right, vh),
                    select,
                    look,
                )
                // `contentClassName="w-64"`.
                .w(256.0),
            )
        }
        OpenMenu::Row { chat, at } | OpenMenu::InboxSnooze { chat, at, .. } => {
            let snooze_open = matches!(ui.menu, Some(OpenMenu::InboxSnooze { .. }));
            let model = SidebarModel::of(h);
            let c = model.chat(&chat)?.clone();
            let in_inbox = h.ui().view == SidebarView::Inbox;
            let row_key = inbox_key(&c);
            let trigger =
                if in_inbox { format!("inbox-more-{row_key}") } else { ChatRow::<H>::more_key(&chat_key(&chat)) };
            let inbox_row = model.inbox.as_ref().filter(|_| in_inbox).and_then(|computed| {
                aiden_shell_core::inbox::INBOX_SECTIONS
                    .iter()
                    .flat_map(|sec| computed.section(*sec))
                    .find(|r| r.key == row_key)
            });
            // `CHAT_ROW_INBOX_ACTIONS[action.kind]`: the row's action leads its menu, unless the
            // row is dimmed (`inboxRowParts` offers no action then).
            let row_action = inbox_row.filter(|r| !r.dimmed).and_then(|r| r.action);
            let can_triage = c.remote.as_ref().is_none_or(|r| r.can_triage);
            let triage = inbox_row.filter(|_| can_triage).map(|r| {
                let mut offer = aiden_shell_core::inbox::inbox_triage_offer(&r.entry.signals, h.sidebar().now);
                // Done or Snooze can't move unseen failed output its computer can't mark read.
                if offer.also_mark_read && c.remote.as_ref().is_some_and(|r| !r.can_mark_read) {
                    offer.done_and_snooze = false;
                }
                TriageMenu { pinned: r.entry.signals.pinned_at.is_some(), offer, disabled: r.dimmed, snooze_open }
            });
            let entries = match &c.remote {
                Some(remote) => remote_chat_row_menu(&remote.actions, in_inbox.then_some(row_action), triage.as_ref()),
                None => {
                    let mut items: Vec<MenuEntry> = row_action.map(inbox_action_entry).into_iter().collect();
                    if let Some(triage) = &triage {
                        items.extend(inbox_triage_entries(triage));
                        items.push(MenuEntry::Separator);
                    }
                    let apple = h.apple_rename_state();
                    items.extend(chat_menu_entries(&c.id, &c.title, apple.as_ref()));
                    items
                }
            };
            let anchor = if at.is_some() {
                if in_inbox { crate::inbox_view::inbox_row_button_key(&row_key) } else { chat_key(&chat) }
            } else {
                trigger.clone()
            };
            let trigger_row = entries.iter().position(|e| matches!(e, MenuEntry::Sub { .. }));
            let id = c.id.clone();
            let touch_key = row_key.clone();
            let parent_return = anchor.clone();
            let remote = c.remote.clone();
            let select: MenuSelect<H> = Rc::new(move |s: &mut H, item: &str, tx: &mut Tx| match item {
                "remote-open" => {
                    if let Some(r) = &remote {
                        s.open_remote_chat(&r.host_id, &r.chat_id, tx);
                    }
                }
                "inbox-action" | "remote-mark-read" => {
                    s.ui_mut().inbox_state.touch_one(&touch_key);
                    match &remote {
                        Some(r) => s.mark_remote_chat_read(&r.host_id, &r.chat_id, tx),
                        None => s.mark_chat_read(&id, tx),
                    }
                }
                "inbox-pin" | "inbox-unpin" | "inbox-done" | "inbox-undone" | "inbox-unsnooze" => {
                    use aiden_shell_core::inbox::InboxTriageKind as Kind;
                    let kind = match item {
                        "inbox-pin" => Kind::Pin,
                        "inbox-unpin" => Kind::Unpin,
                        "inbox-done" => Kind::Done,
                        "inbox-undone" => Kind::Undone,
                        _ => Kind::Unsnooze,
                    };
                    triage_row(s, &id, remote.as_ref(), &touch_key, kind, None, tx);
                }
                "inbox-snooze" => {
                    open_menu(
                        s,
                        OpenMenu::InboxSnooze { chat: id.clone(), at, trigger_row: trigger_row.unwrap_or_default() },
                        SNOOZE_SUBMENU,
                        Some("snooze-hour"),
                        tx.focus_visible(),
                        tx,
                    );
                    // Escape or an outside press in the submenu closes the whole menu (Radix) and
                    // returns focus to the row menu's trigger, not the vanished Snooze row.
                    s.ui_mut().menu_return = Some(parent_return.clone());
                }
                "rename-with-apple" => {
                    s.rename_chat_with_apple(&id, tx);
                }
                _ => match chat_menu_item(item) {
                    Some(ChatMenuItem::Rename) => {
                        let remote = s.remote_sidebar().and_then(|r| r.chats.iter().find(|x| x.id == id));
                        let title = s.sidebar().chats.iter().find(|x| x.id == id).or(remote);
                        let title = title.map(|x| x.title.clone()).unwrap_or_default();
                        crate::dialogs::open_rename(s, &id, &title, false, Some(&chat_key(&id)), tx);
                    }
                    Some(ChatMenuItem::Delete) => {
                        let ids = if s.ui().selection.contains(&id) && s.ui().selection.len() >= 2 {
                            s.ui().selection.ids.clone()
                        } else {
                            vec![id.clone()]
                        };
                        open_delete(s, &ids, Some(&chat_key(&id)), tx);
                    }
                    None => {}
                },
            });
            // While Snooze is open its trigger stays lit and the submenu owns the shared
            // highlight, so the row menu shows no other highlight and pointer moves over it
            // leave the submenu's highlight alone.
            let wiring = if snooze_open {
                SubmenuWiring {
                    highlighted: Some(None),
                    hover: Some(Rc::new(|_: &mut H, _: Option<usize>| {})),
                    back: None,
                }
            } else {
                SubmenuWiring::default()
            };
            let menu = shell_menu_nested(
                h,
                ROW_MENU,
                &anchor,
                &c.title,
                entries,
                sidebar_placement(cx.window_layout(&anchor), sidebar_right, vh).filter(|_| at.is_none()),
                select,
                wiring,
                look,
            );
            Some(match at {
                // The context menu opens at the pointer and keeps `ContextMenuContent`'s own
                // `min-w-48` width.
                Some((x, y)) => el()
                    .key("sidebar-row-menu-layer")
                    .absolute(0.0, 0.0)
                    .child(el().key(ROW_MENU_POINT).absolute(x, y))
                    .child(menu.anchored(ROW_MENU_POINT, rune::Side::Bottom, rune::Align::Start, 2.0)),
                // The row's overflow menu: `contentClassName="w-56"` (sidebar/chat-row.tsx).
                None => menu.w(224.0),
            })
        }
        OpenMenu::Title | OpenMenu::WorkspaceChip | OpenMenu::WorkspaceTools => None,
    }
}

/// Pin, Done or Snooze from a row's menu, on this computer or the paired one the chat lives on.
fn triage_row<H: SidebarHost>(
    s: &mut H,
    id: &str,
    remote: Option<&crate::host::SidebarRemoteChatRef>,
    touch_key: &str,
    kind: aiden_shell_core::inbox::InboxTriageKind,
    until: Option<f64>,
    tx: &mut Tx,
) {
    s.ui_mut().inbox_state.touch_one(touch_key);
    match remote {
        Some(r) => s.triage_remote_chat(&r.host_id, &r.chat_id, kind, until, tx),
        None => s.triage_chat(id, kind, until, tx),
    }
}

/// Element key for the Inbox Snooze submenu (`<SubMenu.Content className="min-w-56">`).
pub const SNOOZE_SUBMENU: &str = "sidebar-snooze-submenu";

/// The open sidebar submenu (Snooze presets anchored beside the Snooze trigger in the row menu).
pub fn sidebar_submenu<H: SidebarHost>(h: &H, _cx: &Cx<H>, look: &Look) -> Option<El> {
    let OpenMenu::InboxSnooze { chat, at, trigger_row } = h.ui().menu.clone()? else {
        return None;
    };
    use aiden_shell_core::inbox::{InboxTriageKind, format_snooze_menu_time, snooze_options};
    let now = h.sidebar().now;
    let utc_offset_ms = h.sidebar().utc_offset_ms;
    let clock = h.sidebar().clock_format;
    let options = snooze_options(now, utc_offset_ms);
    let entries: Vec<MenuEntry> = options
        .iter()
        .map(|opt| {
            let time = format_snooze_menu_time(opt.until, now, utc_offset_ms, clock);
            MenuEntry::Item(MenuItem::new(&format!("snooze-{}", opt.preset.as_str()), opt.label).detail(time))
        })
        .collect();
    let id = chat.clone();
    let remote_chat = h.remote_sidebar().and_then(|r| r.chats.iter().find(|c| c.id == chat));
    let remote = remote_chat.and_then(|c| c.remote.clone());
    let touch_key = match remote_chat {
        Some(c) => inbox_key(c),
        None => aiden_shell_core::sidebar::organize::project_order_key(
            aiden_shell_core::sidebar::organize::LOCAL_SIDEBAR_HOST_ID,
            &chat,
        ),
    };
    let select: MenuSelect<H> = Rc::new(move |s: &mut H, item: &str, tx: &mut Tx| {
        if let Some(opt) = options.iter().find(|o| format!("snooze-{}", o.preset.as_str()) == item) {
            triage_row(s, &id, remote.as_ref(), &touch_key, InboxTriageKind::Snooze, Some(opt.until), tx);
        }
    });
    let anchor = format!("{ROW_MENU}-inbox-snooze");
    // ArrowLeft: the submenu closes and its trigger takes focus and the highlight again.
    let back_chat = chat.clone();
    let wiring = SubmenuWiring {
        back: Some(Rc::new(move |s: &mut H, tx: &mut Tx| {
            open_menu(s, OpenMenu::Row { chat: back_chat.clone(), at }, ROW_MENU, Some("inbox-snooze"), true, tx);
            s.ui_mut().menu_state.highlighted = Some(trigger_row);
        })),
        ..SubmenuWiring::default()
    };
    Some(
        // `SubContent sideOffset={4}`, `min-w-56`.
        shell_menu_nested(h, SNOOZE_SUBMENU, &anchor, "Snooze", entries, None, select, wiring, look)
            .anchored(anchor, rune::Side::Right, rune::Align::Start, 4.0)
            .min_w(224.0),
    )
}

/// Default character budget for workspace path sublabels (`DEFAULT_PATH_TRUNCATE_LENGTH`).
pub const DEFAULT_PATH_TRUNCATE_LENGTH: usize = 44;

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn is_grapheme_extender(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0100..=0xE01EF
    )
}

fn grapheme_slices(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut iter = s.char_indices().peekable();
    while let Some((start, _)) = iter.next() {
        let mut end = s.len();
        while let Some(&(idx, ch)) = iter.peek() {
            if ch == '\u{200D}' {
                iter.next();
                if iter.next().is_some() {
                    continue;
                }
                end = s.len();
                break;
            }
            if is_grapheme_extender(ch) {
                iter.next();
                continue;
            }
            end = idx;
            break;
        }
        out.push(&s[start..end]);
    }
    out
}

/// Keep whole graphemes within a UTF-16 code-unit budget (`pathTextEdge`).
pub fn path_text_edge(value: &str, budget: usize, from_end: bool) -> String {
    let mut segments = grapheme_slices(value);
    if from_end {
        segments.reverse();
    }
    let mut used = 0;
    let mut kept = Vec::new();
    for segment in segments {
        let len = utf16_len(segment);
        if used + len > budget {
            break;
        }
        used += len;
        kept.push(segment);
    }
    if from_end {
        kept.reverse();
    }
    kept.concat()
}

fn format_path_ends(parts: &[&str], left_count: usize, right_count: usize, sep: char, ellipsis: &str) -> String {
    let sep_str = sep.to_string();
    let left = &parts[..left_count];
    let right = &parts[parts.len() - right_count..];
    let prefix = if left[0].is_empty() { format!("{sep}{}", left[1..].join(&sep_str)) } else { left.join(&sep_str) };
    let suffix = right.join(&sep_str);
    if left_count + right_count >= parts.len() {
        return if left[0].is_empty() { format!("{sep}{}", parts[1..].join(&sep_str)) } else { parts.join(&sep_str) };
    }
    if prefix.ends_with(sep) || (prefix.len() == sep.len_utf8() && prefix.starts_with(sep)) {
        format!("{prefix}{ellipsis}{sep}{suffix}")
    } else {
        format!("{prefix}{sep}{ellipsis}{sep}{suffix}")
    }
}

/// Truncate a filesystem path with an ellipsis in the middle (`truncatePathMiddle`).
pub fn truncate_path_middle(path: &str, max_length: usize) -> String {
    if max_length == 0 {
        return String::new();
    }
    if utf16_len(path) <= max_length {
        return path.to_owned();
    }
    let ellipsis = "…";
    if max_length <= 1 {
        return ellipsis.to_owned();
    }
    let budget = max_length - 1;
    let sep = if path.contains('/') {
        Some('/')
    } else if path.contains('\\') {
        Some('\\')
    } else {
        None
    };
    if let Some(sep) = sep {
        let parts: Vec<&str> = path.split(sep).collect();
        if parts.len() >= 2 {
            let is_absolute_unix = parts[0].is_empty();
            let is_windows_drive = parts
                .first()
                .is_some_and(|p| p.len() == 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':');
            let preferred_left = if (is_absolute_unix || is_windows_drive) && parts.len() >= 3 { 2 } else { 1 };
            let mut left_count = preferred_left;
            let mut right_count = 1;
            let mut candidate = format_path_ends(&parts, left_count, right_count, sep, ellipsis);
            if utf16_len(&candidate) > max_length && left_count > 1 {
                left_count = 1;
                candidate = format_path_ends(&parts, left_count, right_count, sep, ellipsis);
            }
            if utf16_len(&candidate) <= max_length {
                while left_count + right_count < parts.len() {
                    let grow_right = right_count <= left_count;
                    let next_left = if grow_right { left_count } else { left_count + 1 };
                    let next_right = if grow_right { right_count + 1 } else { right_count };
                    if next_left + next_right > parts.len() {
                        break;
                    }
                    let next = format_path_ends(&parts, next_left, next_right, sep, ellipsis);
                    if utf16_len(&next) > max_length {
                        break;
                    }
                    left_count = next_left;
                    right_count = next_right;
                    candidate = next;
                }
                if candidate.contains(ellipsis) {
                    return candidate;
                }
            }
        }
    }
    let head = budget.div_ceil(2);
    let tail = budget / 2;
    format!("{}{ellipsis}{}", path_text_edge(path, head, false), path_text_edge(path, tail, true))
}

/// Formats `path` per `format` within `max_length` UTF-16 units (`formatWorkspacePath`).
pub fn format_workspace_path(path: &str, format: WorkspacePathFormat, max_length: usize) -> String {
    if max_length == 0 {
        return String::new();
    }
    if utf16_len(path) <= max_length {
        return path.to_owned();
    }
    if max_length == 1 {
        return "…".to_owned();
    }
    match format {
        WorkspacePathFormat::Start => format!("{}…", path_text_edge(path, max_length - 1, false)),
        WorkspacePathFormat::End => {
            let sep = if path.contains('/') { '/' } else { '\\' };
            let tail = path_text_edge(path, max_length - 1, true);
            if let Some(boundary) = tail.find(sep)
                && boundary < tail.len() - sep.len_utf8()
            {
                format!("…{}", &tail[boundary..])
            } else {
                format!("…{tail}")
            }
        }
        WorkspacePathFormat::Middle => truncate_path_middle(path, max_length),
    }
}

/// Secondary label on a workspace group row (`workspaceSecondaryLabel`).
pub fn workspace_secondary_label(
    workspace: &SidebarWorkspace,
    show_workspace_paths: bool,
    format: WorkspacePathFormat,
) -> String {
    if workspace.no_workspace {
        return String::new();
    }
    let folder = workspace.folder_path.as_deref().filter(|p| !p.is_empty());
    let branch = workspace.worktree_branch.as_deref().filter(|b| !b.is_empty());
    let path = folder
        .filter(|_| show_workspace_paths)
        .map(|folder| format_workspace_path(folder, format, DEFAULT_PATH_TRUNCATE_LENGTH));
    match (branch, path) {
        (Some(branch), Some(path)) => format!("{branch} · {path}"),
        (Some(branch), None) => branch.to_owned(),
        (None, Some(path)) => path,
        (None, None) if folder.is_none() => {
            format!("No folder · {}", workspace.id.chars().take(8).collect::<String>())
        }
        (None, None) => String::new(),
    }
}

/// `workspaceAccessibleName`: the group's disambiguated name, then its branch, path or "No folder"
/// label, so two workspaces with one name never sound alike.
fn group_accessible_name<H: SidebarHost>(h: &H, g: &GroupModel) -> String {
    if g.chats_group || g.remote.is_some() {
        return g.name.clone();
    }
    let format = h.workspace_path_format();
    let label =
        workspace_secondary_label(&g.workspace, format.is_some(), format.unwrap_or(WorkspacePathFormat::Middle));
    if label.is_empty() { g.name.clone() } else { format!("{}, {label}", g.name) }
}

#[allow(clippy::too_many_arguments, reason = "mirrors parts::row_group_draggable with focus-within and optional path")]
fn row_group_with_focus<S: 'static>(
    key: &str,
    expanded: bool,
    glyph: &'static rune::Icon,
    title: &str,
    secondary: Option<(&str, &str, &str)>,
    accessible_name: &str,
    tab_stop: bool,
    on_toggle: RowAction<S>,
    actions: Option<El>,
    rows: Vec<El>,
    drop_indicator: Option<DropPlacement>,
    on_drag: Option<GroupDrag<S>>,
    on_head_focus_within: RowFocus<S>,
    label: Option<El>,
    look: &Look,
) -> El {
    let p = &look.p;
    let label_child = match (label, secondary) {
        (Some(label), _) => label,
        (None, secondary) => match secondary {
            Some((path_key, path_text, full_path)) => col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(title.to_owned()).font(look.t.regular).color(p.text).truncate().w_full().min_w(0.0))
                .child(
                    text(path_text.to_owned())
                        .key(path_key.to_owned())
                        .font(look.t.small)
                        .color(p.text3)
                        .truncate()
                        .w_full()
                        .min_w(0.0)
                        .help(full_path.to_owned()),
                ),
            None => text(title.to_owned()).font(look.t.regular).color(p.text).truncate().grow(1.0).min_w(0.0),
        },
    };
    let mut header = row()
        .key(key.to_owned())
        .role("button")
        .label(format!("{} {accessible_name}", if expanded { "Collapse" } else { "Expand" }))
        .expanded(expanded)
        .grow(1.0)
        .min_w(0.0)
        .min_h(crate::chat_row::ROW_HEIGHT)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        .button_shape()
        .fill(CLEAR)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .focusable(true)
        .press_on_return()
        .tab_index(if tab_stop { 0 } else { -1 })
        .child(
            row()
                .items_center()
                .gap(6.0)
                .a11y_hidden()
                .child(icon(if expanded { &lucide::CHEVRON_DOWN } else { &lucide::CHEVRON_RIGHT }, 18.0).color(p.text2))
                .child(icon(glyph, 18.0).color(p.text2)),
        )
        .child(label_child)
        .on_press(move |s: &mut S, tx: &mut Tx| on_toggle(s, tx));
    if let Some(drag) = &on_drag {
        let drag = drag.clone();
        header = header.drag_threshold(4.0).on_drag(move |s: &mut S, g, tx| drag(s, g, tx));
    }
    let mut head = row()
        .key(format!("{key}-head"))
        .w_full()
        .items_center()
        .gap(2.0)
        .hover_group_pointer()
        .on_focus_within_change(move |s: &mut S, on: bool, tx: &mut Tx| on_head_focus_within(s, on, tx))
        .child(header);
    if let Some(a) = actions {
        head = head.child(a);
    }
    if let Some(drag) = on_drag {
        head = head.drag_threshold(4.0).on_drag(move |s: &mut S, g, tx| drag(s, g, tx));
    }
    let indicator = || el().key(format!("{key}-drop-indicator")).h(2.0).w_full().radius(RADII.pill).fill(p.accent);
    let mut group = col().key(format!("{key}-group")).w_full();
    if drop_indicator == Some(DropPlacement::Before) {
        group = group.child(indicator());
    }
    group = group.child(head);
    if expanded {
        let mut body = col().key(format!("{key}-rows")).w_full().gap(2.0);
        body.extend_children(rows);
        group = group.child(body);
    }
    if drop_indicator == Some(DropPlacement::After) {
        group = group.child(indicator());
    }
    group
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_path_truncation_matches_ts_formats() {
        let path = "/Users/xyz/work/long-parent/projects/aiden";
        assert_eq!(truncate_path_middle("/Users/me/project", DEFAULT_PATH_TRUNCATE_LENGTH), "/Users/me/project");
        assert_eq!(truncate_path_middle("/Users/sambitbiswas/projects/aiden-macos", 28), "/Users/…/aiden-macos");
        assert_eq!(truncate_path_middle("abcdefghijklmnopqrstuvwxyz", 11), "abcde…vwxyz");
        assert_eq!(truncate_path_middle("/Users/long/path", 0), "");
        assert_eq!(truncate_path_middle("/Users/long/path", 1), "…");
        assert_eq!(format_workspace_path(path, WorkspacePathFormat::Middle, 26), "/Users/…/projects/aiden");
        assert_eq!(format_workspace_path(path, WorkspacePathFormat::End, 20), "…/projects/aiden");
        assert_eq!(format_workspace_path(path, WorkspacePathFormat::Start, 20), "/Users/xyz/work/lon…");
        assert_eq!(
            format_workspace_path("/var/folders/xx/aiden-test/Aiden E2E workspace", WorkspacePathFormat::End, 24),
            "…/Aiden E2E workspace"
        );
        assert_eq!(
            format_workspace_path("/Users/me/projects/aiden-agent", WorkspacePathFormat::Start, 16),
            "/Users/me/proje…"
        );
        for format in [WorkspacePathFormat::Middle, WorkspacePathFormat::End, WorkspacePathFormat::Start] {
            for length in [0, 1, 2, 7, 20, 44] {
                assert!(utf16_len(&format_workspace_path(path, format, length)) <= length);
                assert!(
                    utf16_len(&format_workspace_path("C:\\Users\\xyz\\long-parent\\projects\\aiden", format, length))
                        <= length
                );
            }
            assert_eq!(format_workspace_path(" /aiden ", format, DEFAULT_PATH_TRUNCATE_LENGTH), " /aiden ");
            assert_eq!(format_workspace_path("", format, DEFAULT_PATH_TRUNCATE_LENGTH), "");
            assert_eq!(format_workspace_path("/tmp/folder ", format, 99), "/tmp/folder ");
            for unicode in ["/😀😀😀/project", "/e\u{0301}/e\u{0301}/e\u{0301}", "/👩‍💻👩‍💻/project"]
            {
                for length in [2, 3, 4, 8, 12] {
                    let label = format_workspace_path(unicode, format, length);
                    assert!(utf16_len(&label) <= length, "{unicode}@{length} -> {label}");
                    assert!(!label.contains("…\u{0301}") && !label.contains("e…"));
                    assert!(!label.contains("\u{200D}…") && !label.contains("…\u{200D}"));
                }
            }
        }
        let no_ws = SidebarWorkspace {
            id: "no-ws".to_owned(),
            name: "Chats".to_owned(),
            folder_path: Some(path.to_owned()),
            worktree_branch: None,
            no_workspace: true,
            created_at: 0.0,
            updated_at: 0.0,
        };
        assert_eq!(workspace_secondary_label(&no_ws, true, WorkspacePathFormat::End), "");
        let folderless = SidebarWorkspace { folder_path: None, no_workspace: false, ..no_ws };
        assert_eq!(workspace_secondary_label(&folderless, true, WorkspacePathFormat::Middle), "No folder · no-ws");
    }
}
