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
    COLLAPSED_WORKSPACE_CHAT_LIMIT, ChatMenuItem, GroupMenuInput, GroupMenuItem, NO_WORKSPACE_GROUP_LABEL,
    SidebarChatSummary, SidebarDisplayOptions, SidebarOrganizeInput, SidebarProjectSort, SidebarView, SidebarWorkspace,
    can_move_project_key, group_menu_items, group_new_chat_label, latest_project_chat, local_sidebar_project_key,
    local_sidebar_projects, move_project_key, organize_sidebar, show_more_label, sidebar_group_workspace_id,
    visible_project_chats,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, MenuTone};
use aiden_ui::pal::CLEAR;
use rune::{Cx, El, FileDialogOptions, GrowthSpec, Key, ScrollSpec, Tx, col, el, icon, row, text_input};

use crate::chat_row::{ChatRow, RowAction, RowFocus, RowMenu, chat_row_context, list_item};
use crate::focus_recovery::Recovery;
use crate::host::{LoadState, OpenMenu, ShellDialog, ShellUi, SidebarChat, SidebarHost, started_by_chat_label};
use crate::look::{HEADER_BAND, Look, sidebar_surface};
use crate::menus::{MenuSelect, open_menu, shell_menu, sidebar_placement};
use crate::organize_menu::{OrganizeChoice, organize_entries};
use crate::parts::{inline_state, row_group, section_header, selection_bar};
use crate::primary_nav::PrimaryNav;
use crate::roving::{Arrival, RovingAction, RovingItem};

/// The sidebar's key (`data-focus-region="sidebar"`).
pub const SIDEBAR_KEY: &str = "sidebar";
/// The search field.
pub const SEARCH_KEY: &str = "sidebar-search";
/// The roving chat list.
pub const LIST_KEY: &str = "sidebar-list";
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

/// Opens the delete confirmation for `ids` (one chat, or the selection).
pub fn confirm_delete<H: SidebarHost>(s: &mut H, ids: &[String], opener: Option<&str>) {
    let chats: Vec<(String, String)> = ids
        .iter()
        .filter_map(|id| s.sidebar().chats.iter().find(|c| &c.id == id).map(|c| (c.id.clone(), c.title.clone())))
        .collect();
    if chats.is_empty() {
        return;
    }
    let model = SidebarModel::of(s);
    let keys = model.row_keys();
    let removed: BTreeSet<&str> = chats.iter().map(|(id, _)| id.as_str()).collect();
    let removed_keys: Vec<String> = removed.iter().map(|id| chat_key(id)).collect();
    let removed_set: BTreeSet<&str> = removed_keys.iter().map(String::as_str).collect();
    let return_to = crate::focus_recovery::focus_after_removal(&keys, &removed_set, |_| true).map(str::to_owned);
    s.ui_mut().open_dialog(ShellDialog::Delete { chats, return_to }, opener);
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
        manual,
        can_move: g.can_move,
    });
    let mut out = Vec::new();
    let mut moved = false;
    for item in items {
        match item {
            GroupMenuItem::Remove => {}
            GroupMenuItem::MoveUp | GroupMenuItem::MoveDown => {
                if !moved {
                    out.push(MenuEntry::Separator);
                    moved = true;
                }
                out.push(MenuEntry::Item(MenuItem::new(group_item_id(item), item.label())));
            }
            _ => out.push(MenuEntry::Item(MenuItem::new(group_item_id(item), item.label()))),
        }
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
    r.context = chat_row_context(&key, chat.worktree_branch.as_deref(), chat.pull_request.as_ref(), look);
    r.shortcut_hint = model.hints.get(&chat.id).cloned();
    r.shortcuts_revealed = ui.shortcuts_revealed;
    r.in_selection = ui.selection.contains(&chat.id);
    r.tab_stop = tab_stop == Some(key.as_str());
    r.mark_time = ui.mark_time;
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
}

fn group_el<H: SidebarHost>(
    h: &H,
    model: &SidebarModel,
    g: &GroupModel,
    tab_stop: Option<&str>,
    shared: &Shared,
    look: &Look,
) -> El {
    let data = h.sidebar();
    let ui = h.ui();
    let key = group_key(&g.workspace.id);
    let blocked = data.settings_blocked.is_some();
    let ws = g.workspace.id.clone();
    let new_label = group_new_chat_label(&g.name, g.chats_group);
    // A row's own buttons sit beside the list's Tab stop only on that row.
    let own_tab = if tab_stop == Some(key.as_str()) { 0 } else { -1 };
    let new_chat = {
        let ws = ws.clone();
        Button::<H>::new(format!("{key}-new"), new_label.clone())
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .icon_only()
            .disabled(blocked)
            .on_press(move |s: &mut H, tx| s.new_chat(Some(&ws), tx))
            .build(&look.p, &look.t)
            .tab_index(own_tab)
            .group_opacity(0.0, 1.0)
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
            .has_popup(rune::HasPopup::Menu)
            .tab_index(own_tab)
    };
    let more = if menu_open { more } else { more.group_opacity(0.0, 1.0) };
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
    row_group(
        &key,
        g.expanded,
        if g.chats_group { &lucide::MESSAGE_CIRCLE } else { &lucide::FOLDER },
        &g.name,
        &g.name,
        tab_stop == Some(key.as_str()),
        toggle,
        Some(actions),
        rows,
        look,
    )
    .on_focus_within_change({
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
        .on_key(|s: &mut H, ev, tx| {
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
            .px(10.0)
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
    let shared = Shared { selectable: Rc::new(model.selectable.clone()), keys: Rc::new(model.row_keys()) };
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
            Some(state) => blocks
                .push(("workspaces".to_owned(), col().w_full().mt(20.0).child(head).child(state_block(state, true)))),
            None => {
                blocks.push(("workspaces".to_owned(), col().w_full().mt(20.0).child(head)));
                for g in &model.groups {
                    blocks.push((
                        group_key(&g.workspace.id) + "-block",
                        group_el(h, &model, g, tab_stop.as_deref(), &shared, look),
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
                    .push(("recent".to_owned(), col().w_full().mt(20.0).child(head).child(state_block(state, false))));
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
                    let mut c = col().key(format!("section-{}-block", s.id)).w_full().mt(20.0).child(head);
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
        .key(LIST_KEY)
        .role("group")
        .label("Chats")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .focusable(ui.recovery.container_focusable())
        .tab_index(-1)
        .no_focus_ring()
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
                        .px(10.0)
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
            Rc::new(move |s: &mut H, _tx: &mut Tx| confirm_delete(s, &ids, Some("selection-bar-delete"))),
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
    let _ = cx;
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
                        s.ui_mut().project_sort = c;
                        s.persist("aiden-agent.sidebar.v1:projectSort", c.as_str().to_owned());
                    }
                    None => {}
                }
                tx.return_focus(ORGANIZE_KEY, tx.focus_visible());
            });
            Some(shell_menu(
                h,
                ORGANIZE_MENU,
                ORGANIZE_KEY,
                entries,
                sidebar_placement(cx.window_layout(ORGANIZE_KEY), sidebar_right, vh),
                select,
                look,
            ))
        }
        OpenMenu::AddWorkspace => {
            let select: MenuSelect<H> = Rc::new(|s: &mut H, id: &str, tx: &mut Tx| match id {
                "open-folder" => open_folder_as_workspace::<H>(tx),
                "new-empty" => s.new_empty_workspace(tx),
                _ => {}
            });
            Some(shell_menu(
                h,
                ADD_WORKSPACE_MENU_KEY,
                ADD_WORKSPACE_KEY,
                add_workspace_entries(),
                sidebar_placement(cx.window_layout(ADD_WORKSPACE_KEY), sidebar_right, vh),
                select,
                look,
            ))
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
            Some(shell_menu(
                h,
                GROUP_MENU,
                &trigger,
                entries,
                sidebar_placement(cx.window_layout(&trigger), sidebar_right, vh),
                select,
                look,
            ))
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
                    confirm_delete(s, &ids, Some(&chat_key(&id)));
                }
                None => {}
            });
            let anchor = if at.is_some() { chat_key(&chat) } else { trigger.clone() };
            let mut m = shell_menu(
                h,
                ROW_MENU,
                &anchor,
                entries,
                sidebar_placement(cx.window_layout(&anchor), sidebar_right, vh),
                select,
                look,
            );
            if let Some((x, y)) = at {
                m = m.absolute(x, y);
            }
            Some(m)
        }
        OpenMenu::Title => None,
    }
}
