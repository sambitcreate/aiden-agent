//! The chat sidebar (TS `chat-sidebar.tsx`, `ui.tsx` `Sidebar`): the 52 pt drag band, Search
//! chats…, the primary nav, the Workspaces outline (groups that expand to four chats and Show n
//! more, per-group New chat and ••• menu, Organize and Add workspace menus) or the Recent
//! sections, the multi-selection bar, and the footer's Settings row.
//!
//! The list is one roving Tab stop with typeahead; ⌘-click and Shift select chats; a removed
//! focused chat hands focus to the one that took its place. Sections render as virtual rows,
//! so a long history builds only what is on screen.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_shell_core::sidebar::{
    COLLAPSED_WORKSPACE_CHAT_LIMIT, ChatMenuItem, DropPlacement, GroupMenuInput, GroupMenuItem,
    NO_WORKSPACE_GROUP_LABEL, SidebarChatSummary, SidebarDisplayOptions, SidebarOrganizeInput, SidebarProjectSort,
    SidebarView, SidebarWorkspace, can_move_project_key, group_menu_items, group_new_chat_label, latest_project_chat,
    local_sidebar_project_key, local_sidebar_projects, move_project_key, move_project_key_to, organize_sidebar,
    show_more_label, sidebar_group_workspace_id, visible_project_chats,
};
use aiden_theme::WorkspacePathFormat;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, MenuTone};
use aiden_ui::pal::CLEAR;
use rune::{
    Cx, Drag, El, FileDialogOptions, GrowthSpec, Key, Mods, Phase, ScrollSpec, Tx, col, el, icon, row, text, text_input,
};

use crate::chat_row::{ChatRow, RowAction, RowFocus, RowMenu, chat_row_context, list_item};
use crate::focus_recovery::Recovery;
use crate::host::{
    LoadState, OpenMenu, ShellDialog, ShellUi, ShellUiAccess, SidebarChat, SidebarHost, started_by_chat_label,
};
use crate::look::{HEADER_BAND, Look, sidebar_surface};
use crate::menus::{MenuSelect, open_menu, shell_menu, sidebar_placement};
use crate::organize_menu::{OrganizeChoice, organize_entries};
use crate::parts::{GroupDrag, inline_state, section_header, selection_bar};
use crate::primary_nav::PrimaryNav;
use crate::roving::{Arrival, RovingAction, RovingItem};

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
/// The Settings and Profile rows.
pub const SETTINGS_KEY: &str = "sidebar-settings";
pub const PROFILE_KEY: &str = "sidebar-profile";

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
    key.strip_prefix("chat-").or_else(|| key.strip_prefix("draft-"))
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
    pub state: Option<ListState>,
    /// Every roving row, in order.
    pub rows: Vec<RovingItem>,
    /// Selectable chat ids, in display order.
    pub selectable: Vec<String>,
    /// ⌘-number hints by chat id.
    pub hints: BTreeMap<String, String>,
    pub project_order: Vec<String>,
}

impl SidebarModel {
    /// Organizes `h`'s chats as the sidebar shows them now.
    pub fn of<H: SidebarHost>(h: &H) -> Self {
        let data = h.sidebar();
        let ui = h.ui();
        let search = ui.search.text.clone();
        let searching = !search.trim().is_empty();
        let projects = local_sidebar_projects(&data.workspaces);
        let (drafts, saved): (Vec<&SidebarChat>, Vec<&SidebarChat>) = data.chats.iter().partition(|c| c.draft);
        let summaries: Vec<SidebarChatSummary<SidebarChat>> = saved
            .iter()
            .map(|c| SidebarChatSummary {
                key: c.id.clone(),
                project_key: local_sidebar_project_key(&sidebar_group_workspace_id(&c.workspace_id, &data.workspaces)),
                title: c.title.clone(),
                created_at: Some(c.created_at),
                last_activity_at: Some(c.last_activity_at),
                data: (*c).clone(),
            })
            .collect();
        let organized = organize_sidebar(&SidebarOrganizeInput {
            projects: &projects,
            chats: &summaries,
            search: &search,
            view: ui.view,
            chat_sort: ui.chat_sort,
            project_sort: ui.project_sort,
            project_order: &ui.project_order,
            now: data.now,
            utc_offset_ms: data.utc_offset_ms,
        });
        let expanded =
            |p: &aiden_shell_core::sidebar::SidebarProjectSummary<SidebarWorkspace>| ui.expanded.contains(&p.data.id);
        let revealed =
            |p: &aiden_shell_core::sidebar::SidebarProjectSummary<SidebarWorkspace>| ui.revealed.contains(&p.data.id);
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
        let manual = ui.project_sort == SidebarProjectSort::Manual;
        if ui.view == SidebarView::Projects {
            for g in &organized.project_groups {
                let ws = g.project.data.clone();
                let chats_group = ws.no_workspace;
                let name = if chats_group { NO_WORKSPACE_GROUP_LABEL.to_owned() } else { ws.name.clone() };
                let is_expanded = searching || ui.expanded.contains(&ws.id);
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
                                .current(open == Some(c.id.as_str()))
                                .in_folder(header.clone()),
                        );
                        selectable.push(c.id.clone());
                    }
                    if g.chats.is_empty() && group_drafts.is_empty() {
                        rows.push(RovingItem::new(format!("{header}-new-chat"), "New chat").in_folder(header.clone()));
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
                });
            }
        } else if ui.view == SidebarView::Inbox {
            let query = search.trim().to_ascii_lowercase();
            let matching: Vec<&SidebarChat> = saved
                .iter()
                .copied()
                .filter(|c| query.is_empty() || c.title.to_ascii_lowercase().contains(&query))
                .collect();
            let by_id: BTreeMap<&str, &SidebarChat> = matching.iter().map(|c| (c.id.as_str(), *c)).collect();
            let live_sections = || {
                let mut needs_you: Vec<SidebarChat> = matching
                    .iter()
                    .copied()
                    .filter(|c| {
                        matches!(
                            c.state,
                            aiden_shared::chat_row_state::ChatRowState::NeedsApproval
                                | aiden_shared::chat_row_state::ChatRowState::NeedsInput
                        )
                    })
                    .cloned()
                    .collect();
                needs_you.sort_by(|a, b| {
                    let rank = |s: aiden_shared::chat_row_state::ChatRowState| match s {
                        aiden_shared::chat_row_state::ChatRowState::NeedsApproval => 0u8,
                        aiden_shared::chat_row_state::ChatRowState::NeedsInput => 1u8,
                        _ => 2u8,
                    };
                    rank(a.state).cmp(&rank(b.state)).then_with(|| b.last_activity_at.total_cmp(&a.last_activity_at))
                });
                let mut earlier: Vec<SidebarChat> = matching
                    .iter()
                    .copied()
                    .filter(|c| {
                        !matches!(
                            c.state,
                            aiden_shared::chat_row_state::ChatRowState::NeedsApproval
                                | aiden_shared::chat_row_state::ChatRowState::NeedsInput
                                | aiden_shared::chat_row_state::ChatRowState::Working
                        )
                    })
                    .cloned()
                    .collect();
                earlier.sort_by(|a, b| b.last_activity_at.total_cmp(&a.last_activity_at));
                let mut working: Vec<SidebarChat> = matching
                    .iter()
                    .copied()
                    .filter(|c| c.state == aiden_shared::chat_row_state::ChatRowState::Working)
                    .cloned()
                    .collect();
                working.sort_by(|a, b| b.last_activity_at.total_cmp(&a.last_activity_at));
                let mut out = Vec::new();
                if !needs_you.is_empty() {
                    out.push(SectionModel {
                        id: "needs-you".to_owned(),
                        label: "Needs you".to_owned(),
                        chats: needs_you,
                    });
                }
                if !earlier.is_empty() {
                    out.push(SectionModel { id: "earlier".to_owned(), label: "Earlier".to_owned(), chats: earlier });
                }
                if !working.is_empty() {
                    out.push(SectionModel { id: "working".to_owned(), label: "Working".to_owned(), chats: working });
                }
                out
            };
            let built = if ui.inbox_frozen
                && let Some(frozen) = &ui.inbox_frozen_sections
            {
                let mut out = Vec::new();
                for (id, label, chat_ids) in frozen {
                    let chats: Vec<SidebarChat> =
                        chat_ids.iter().filter_map(|cid| by_id.get(cid.as_str()).map(|c| (*c).clone())).collect();
                    if !chats.is_empty() {
                        out.push(SectionModel { id: id.clone(), label: label.clone(), chats });
                    }
                }
                out
            } else {
                live_sections()
            };
            for s in built {
                for c in &s.chats {
                    rows.push(RovingItem::new(chat_key(&c.id), c.title.clone()).current(open == Some(c.id.as_str())));
                    selectable.push(c.id.clone());
                }
                sections.push(s);
            }
        } else {
            for s in &organized.chat_sections {
                let chats: Vec<SidebarChat> = s.chats.iter().map(|c| c.data.clone()).collect();
                for c in &chats {
                    rows.push(RovingItem::new(chat_key(&c.id), c.title.clone()).current(open == Some(c.id.as_str())));
                    selectable.push(c.id.clone());
                }
                sections.push(SectionModel { id: s.id.clone(), label: s.label.clone(), chats });
            }
        }
        let empty = if ui.view == SidebarView::Projects { groups.is_empty() } else { sections.is_empty() };
        let state = match data.load {
            LoadState::Loading => Some(ListState::Loading),
            LoadState::Error => Some(ListState::Error),
            LoadState::Ready if empty && searching => Some(ListState::NoMatches),
            LoadState::Ready if empty => Some(ListState::Empty),
            LoadState::Ready => None,
        };
        if state.is_some() {
            rows.clear();
            selectable.clear();
            groups.clear();
            sections.clear();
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
            view: ui.view,
            searching,
            groups,
            sections,
            state,
            rows,
            selectable,
            hints,
            project_order: organized.project_order,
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
    let ui = s.ui_mut();
    if !ui.expanded.remove(workspace_id) {
        ui.expanded.insert(workspace_id.to_owned());
    }
    let ids: Vec<String> = ui.expanded.iter().cloned().collect();
    s.persist("aiden-agent.sidebar.v1:expandedWorkspaceIds", ids.join(","));
}

/// Delay before holding Command (Ctrl on Linux) reveals `⌘1-9` chat hints (`COMMAND_CHAT_SHORTCUT_REVEAL_MS`).
pub const SHORTCUT_REVEAL_DELAY_MS: f64 = 500.0;

/// Updates the held-Command shortcut reveal timer when held modifier flags change (TS
/// `useHeldModifierReveal` over the `chat.jump.N` bindings, `Command+N`). Only the primary
/// modifier (⌘, Ctrl off macOS) is tracked: holding it arms a 500 ms reveal, and releasing it
/// hides the hints and disarms the timer. Other modifiers held with it neither arm nor cancel
/// the reveal, and neither does a key pressed while it is held; a quick chord stays hidden
/// because ⌘ is released before the delay ends.
pub fn modifiers_changed<H: ShellUiAccess>(s: &mut H, mods: Mods, tx: &mut Tx) {
    let now_ms = tx.clock() * 1000.0;
    let ui = s.ui_mut();
    if mods.cmd {
        if !ui.shortcuts_revealed && ui.shortcut_reveal_due_ms.is_none() {
            ui.shortcut_reveal_due_ms = Some(now_ms + SHORTCUT_REVEAL_DELAY_MS);
            tx.wake_at(tx.clock() + SHORTCUT_REVEAL_DELAY_MS / 1000.0);
        }
    } else {
        ui.shortcut_reveal_due_ms = None;
        ui.shortcuts_revealed = false;
    }
}

/// Disarms the shortcut-hint reveal and hides the hints (the window blurred or went off screen).
pub fn cancel_shortcut_reveal<H: ShellUiAccess>(s: &mut H) {
    let ui = s.ui_mut();
    ui.shortcut_reveal_due_ms = None;
    ui.shortcuts_revealed = false;
}

/// Advances the held-Command shortcut reveal timer on poll. Returns `true` when hints appear.
pub fn tick_shortcut_reveal<H: ShellUiAccess>(s: &mut H, now_ms: f64) -> bool {
    let ui = s.ui_mut();
    if ui.shortcut_reveal_due_ms.is_some_and(|due| now_ms >= due) {
        ui.shortcut_reveal_due_ms = None;
        ui.shortcuts_revealed = true;
        return true;
    }
    false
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

fn chat_menu_entries(title: &str) -> Vec<MenuEntry> {
    let _ = title;
    vec![
        MenuEntry::Item(MenuItem::new("rename", "Rename").icon(&lucide::PENCIL)),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem::new("delete", "Delete").icon(&lucide::TRASH_2).tone(MenuTone::Red)),
    ]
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
            MenuItem::new("remove", &format!("Remove “{}”", g.workspace.name))
                .icon(&lucide::TRASH_2)
                .tone(MenuTone::Red),
        ));
    }
    out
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
        FileDialogOptions {
            title: "Open folder as workspace".to_owned(),
            directory: None,
            file_name: None,
            filters: Vec::new(),
        },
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
    r.started_by_chat = chat.started_by_chat.as_deref().map(started_by_chat_label);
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
    r.on_hover = Some(row_hot::<H>(&key, |ui| &mut ui.hovered_row));
    r.on_focus_within = Some(row_hot::<H>(&key, |ui| &mut ui.focused_row));
    if !chat.draft {
        r.menu = Some(row_menu::<H>(&chat.id));
        r.menu_open = matches!(&ui.menu, Some(OpenMenu::Row { chat: c, .. }) if *c == chat.id);
    }
    r.build(look)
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
}

fn resolve_drop_target(
    rects: &[(String, [f32; 4])],
    dragged_key: &str,
    pointer_y: f32,
) -> Option<(String, DropPlacement)> {
    if rects.is_empty() {
        return None;
    }
    let hit = rects.iter().find(|(_, r)| pointer_y >= r[1] && pointer_y <= r[1] + r[3]).or_else(|| {
        rects.iter().min_by(|(_, a), (_, b)| {
            let da = (pointer_y - (a[1] + a[3] / 2.0)).abs();
            let db = (pointer_y - (b[1] + b[3] / 2.0)).abs();
            da.total_cmp(&db)
        })
    })?;
    if hit.0 == dragged_key {
        return None;
    }
    let placement = if pointer_y < hit.1[1] + hit.1[3] / 2.0 { DropPlacement::Before } else { DropPlacement::After };
    Some((hit.0.clone(), placement))
}

fn group_el<H: SidebarHost>(
    h: &H,
    cx: &Cx<H>,
    model: &SidebarModel,
    g: &GroupModel,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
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
    let more_label = format!("Actions for {}", g.name);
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
                Some(&lucide::SQUARE_PEN),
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
    let manual_drag = ui.project_sort == SidebarProjectSort::Manual && !model.searching;
    let drop_indicator =
        ui.project_drop_target.as_ref().filter(|(k, _)| *k == g.project_key).map(|(_, placement)| *placement);
    let self_y = cx.window_layout(&head_key).map_or(0.0, |r| r[1]);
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
            let budget = cx
                .window_layout(&path_key)
                .map_or(24, |r| ((r[2].max(0.0) / char_width).floor() as usize).clamp(24, 512));
            let visual_path = format_workspace_path(folder, format, budget);
            let secondary_a11y = workspace_secondary_label(&g.workspace, true, format);
            let accessible_name =
                if secondary_a11y.is_empty() { g.name.clone() } else { format!("{}, {secondary_a11y}", g.name) };
            (Some((path_key, visual_path, folder)), accessible_name)
        }
        _ => (None, g.name.clone()),
    };
    let group_el = row_group_with_focus(
        &key,
        g.expanded,
        glyph,
        &g.name,
        secondary.as_ref().map(|(k, v, full)| (k.as_str(), v.as_str(), *full)),
        &accessible_name,
        tab_stop == Some(key.as_str()),
        toggle,
        Some(actions),
        rows,
        drop_indicator,
        on_drag,
        row_hot::<H>(&head_key, |ui| &mut ui.focused_row),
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
            open_menu(s, OpenMenu::Row { chat: id.to_owned(), at: None }, ROW_MENU, Some("rename"), true, tx);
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
    let data = h.sidebar();
    let ui = h.ui();
    let p = &look.p;
    let model = SidebarModel::of(h);
    let tab_stop = ui.roving.stop(&model.rows).map(str::to_owned);
    let group_rects: Vec<(String, [f32; 4])> = model
        .groups
        .iter()
        .filter_map(|g| {
            cx.window_layout(&format!("{}-head", group_key(&g.workspace.id))).map(|r| (g.project_key.clone(), r))
        })
        .collect();
    let shared = Shared {
        selectable: Rc::new(model.selectable.clone()),
        keys: Rc::new(model.row_keys()),
        group_rects: Rc::new(group_rects),
        project_order: Rc::new(model.project_order.clone()),
    };
    let nav = PrimaryNav::<H> {
        pathname: data.pathname.clone(),
        caps: data.caps,
        new_agent_disabled: data.new_agent_disabled,
        open_bot_shown_below: false,
        new_chat_in_shortcut: None,
        on_new_agent: Rc::new(|s: &mut H, tx: &mut Tx| s.new_chat(None, tx)),
        on_new_chat_in: data
            .caps
            .new_chat_in
            .then(|| -> RowAction<H> { Rc::new(|s: &mut H, tx: &mut Tx| s.new_chat_in(tx)) }),
        on_navigate: Rc::new(|s: &mut H, path: &str, tx: &mut Tx| s.navigate(path, tx)),
    }
    .build(look);

    // Blocks: the list's virtual rows. Each group or section is one row, so a sticky header
    // shows while any of its section does.
    let mut blocks: Vec<(String, El)> = vec![("nav".to_owned(), nav)];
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
    let list_title = |el: El| el.px(10.0).mb(6.0).fill(p.sidebar).sticky_top(0.0);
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
    if model.view == SidebarView::Projects {
        let head = list_title(section_header::<H>(
            "workspaces-header",
            "Workspaces",
            None,
            None,
            Some(header_actions(true)),
            look,
        ));
        match model.state {
            Some(state) => blocks.push((
                "workspaces".to_owned(),
                // `SidebarList > SidebarListGroup` is the list's first child: `first:mt-0`.
                col().w_full().px(10.0).child(head).child(state_block(state, true)),
            )),
            None => {
                blocks.push(("workspaces".to_owned(), col().w_full().px(10.0).child(head)));
                for (i, g) in model.groups.iter().enumerate() {
                    // The web's `flex flex-col gap-0.5` between a workspace's RowGroups.
                    blocks.push((
                        group_key(&g.workspace.id) + "-block",
                        col().w_full().px(10.0).pt(if i == 0 { 0.0 } else { 2.0 }).child(group_el(
                            h,
                            cx,
                            &model,
                            g,
                            tab_stop.as_deref(),
                            &shared,
                            look,
                        )),
                    ));
                }
            }
        }
    } else {
        match model.state {
            Some(state) => {
                let label = if model.view == SidebarView::Recent { "Recent" } else { "Inbox" };
                let head = list_title(section_header::<H>(
                    "recent-header",
                    label,
                    None,
                    None,
                    Some(header_actions(false)),
                    look,
                ));
                blocks
                    .push(("recent".to_owned(), col().w_full().px(10.0).child(head).child(state_block(state, false))));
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
                    if model.view == SidebarView::Inbox {
                        c = c.role("group").label(s.label.clone());
                    }
                    let mut rows_col = col().w_full().gap(2.0);
                    for chat in &s.chats {
                        rows_col =
                            rows_col.child(chat_row_el(h, &model, chat, false, tab_stop.as_deref(), &shared, look));
                    }
                    c = c.child(rows_col);
                    blocks.push((format!("section-{}", s.id), c));
                }
            }
        }
    }
    let blocks = Rc::new(blocks);
    let count = blocks.len();
    let key_blocks = blocks.clone();
    let build_blocks = blocks.clone();
    let rows = Rc::new(model.rows.clone());
    let mut list = col()
        .key(if model.view == SidebarView::Inbox { INBOX_VIEW_KEY } else { LIST_KEY })
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .focusable(ui.recovery.container_focusable())
        .tab_index(-1)
        .no_focus_ring();
    if model.view == SidebarView::Inbox {
        let snapshot: Vec<(String, String, Vec<String>)> = model
            .sections
            .iter()
            .map(|s| (s.id.clone(), s.label.clone(), s.chats.iter().map(|c| c.id.clone()).collect()))
            .collect();
        list = list.on_hover_change(move |s: &mut H, entered: bool, _tx: &mut Tx| {
            let ui = s.ui_mut();
            if entered {
                if !ui.inbox_frozen {
                    ui.inbox_frozen = true;
                    ui.inbox_frozen_sections = Some(snapshot.clone());
                }
            } else {
                ui.inbox_frozen = false;
                ui.inbox_frozen_sections = None;
            }
        });
    }
    list = list
        .on_key(list_keys::<H>(rows, shared.selectable.clone()))
        .on_focus_within_change({
            let keys = shared.keys.clone();
            move |s: &mut H, inside: bool, _tx: &mut Tx| {
                if !inside {
                    let ui = s.ui_mut();
                    ui.roving.focus_out();
                    ui.recovery.focus_left(&keys);
                }
            }
        })
        .child(
            col()
                .key(format!("{LIST_KEY}-scroll"))
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec { stick_bottom: false })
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
                            move |_s: &H, i| Cow::Owned(key_blocks.get(i).map(|b| b.0.clone()).unwrap_or_default()),
                            move |_s: &H, i| build_blocks.get(i).map(|b| b.1.clone()).unwrap_or_else(el),
                        ),
                ),
        );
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
    if data.caps.profile {
        footer = footer.child(list_item::<H>(
            PROFILE_KEY,
            "Profile",
            Some(&lucide::USER_ROUND),
            data.pathname == "/profile",
            blocked,
            None,
            false,
            Rc::new(|s: &mut H, tx: &mut Tx| s.navigate("/profile", tx)),
            look,
        ));
    }
    footer = footer.child(list_item::<H>(
        SETTINGS_KEY,
        "Settings",
        Some(&lucide::SETTINGS),
        data.pathname == "/settings",
        blocked,
        None,
        false,
        Rc::new(|s: &mut H, tx: &mut Tx| s.navigate("/settings", tx)),
        look,
    ));
    if let Some(reason) = &data.settings_blocked {
        footer = footer.help(reason.clone());
    }
    let _ = CLEAR;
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
            let entries = organize_entries(ui.view, ui.chat_sort, ui.project_sort, h.sidebar().caps.inbox);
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
            let entries =
                group_menu_entries(&g, h.sidebar().workspaces.len(), ui.project_sort == SidebarProjectSort::Manual);
            let order = model.project_order.clone();
            let select: MenuSelect<H> = Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| match group_item_of(id) {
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
                    &format!("Actions for {}", g.name),
                    entries,
                    sidebar_placement(cx.window_layout(&trigger), sidebar_right, vh),
                    select,
                    look,
                )
                // `contentClassName="w-64"`.
                .w(256.0),
            )
        }
        OpenMenu::Row { chat, at } => {
            let model = SidebarModel::of(h);
            let c = model.chat(&chat)?.clone();
            let trigger = ChatRow::<H>::more_key(&chat_key(&chat));
            let entries = chat_menu_entries(&c.title);
            let id = c.id.clone();
            let select: MenuSelect<H> = Rc::new(move |s: &mut H, item: &str, tx: &mut Tx| match chat_menu_item(item) {
                Some(ChatMenuItem::Rename) => {
                    let title =
                        s.sidebar().chats.iter().find(|x| x.id == id).map(|x| x.title.clone()).unwrap_or_default();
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
            });
            let anchor = if at.is_some() { chat_key(&chat) } else { trigger.clone() };
            let mut m = shell_menu(
                h,
                ROW_MENU,
                &anchor,
                &c.title,
                entries,
                sidebar_placement(cx.window_layout(&anchor), sidebar_right, vh),
                select,
                look,
            );
            match at {
                // The context menu keeps `ContextMenuContent`'s own `min-w-48` width.
                Some((x, y)) => m = m.absolute(x, y),
                // The row's overflow menu: `contentClassName="w-56"` (sidebar/chat-row.tsx).
                None => m = m.w(224.0),
            }
            Some(m)
        }
        OpenMenu::Title | OpenMenu::WorkspaceChip | OpenMenu::WorkspaceTools => None,
    }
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
    if show_workspace_paths
        && !workspace.no_workspace
        && let Some(folder) = workspace.folder_path.as_deref().filter(|p| !p.is_empty())
    {
        format_workspace_path(folder, format, DEFAULT_PATH_TRUNCATE_LENGTH)
    } else {
        String::new()
    }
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
    look: &Look,
) -> El {
    let p = &look.p;
    let label_child = match secondary {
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
        .radius(RADII.control)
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
        .on_press_tx(move |s: &mut S, tx| on_toggle(s, tx));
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
            no_workspace: true,
            created_at: 0.0,
            updated_at: 0.0,
        };
        assert_eq!(workspace_secondary_label(&no_ws, true, WorkspacePathFormat::End), "");
        let folderless = SidebarWorkspace { folder_path: None, no_workspace: false, ..no_ws };
        assert_eq!(workspace_secondary_label(&folderless, true, WorkspacePathFormat::Middle), "");
    }
}
