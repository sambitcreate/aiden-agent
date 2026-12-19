//! Sidebar menu, footer and multi-select models (shell spec 2.3). Labels match the React app.

use std::collections::BTreeSet;

/// An Add workspace menu item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddWorkspaceItem {
    /// "Open folder as workspace…".
    OpenFolder,
    /// "New empty workspace".
    NewEmpty,
}

impl AddWorkspaceItem {
    /// Label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OpenFolder => "Open folder as workspace…",
            Self::NewEmpty => "New empty workspace",
        }
    }
}

/// The Add workspace menu (`aria-label` "Add workspace").
pub const ADD_WORKSPACE_MENU: [AddWorkspaceItem; 2] = [AddWorkspaceItem::OpenFolder, AddWorkspaceItem::NewEmpty];

/// One "New chat in…" palette entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChatTarget {
    /// Workspace id (the Chats group's home id for no-workspace).
    pub workspace_id: String,
    /// Label.
    pub label: String,
}

/// The "New chat in…" palette: the Chats group first when offered, then every pickable workspace.
#[must_use]
pub fn new_chat_targets(workspaces: &[super::SidebarWorkspace]) -> Vec<NewChatTarget> {
    let mut out = Vec::new();
    if let Some(home) = super::no_workspace_home(workspaces) {
        out.push(NewChatTarget { workspace_id: home.id.clone(), label: super::NO_WORKSPACE_LABEL.to_owned() });
    }
    out.extend(super::workspace_choices(workspaces).into_iter().map(|w| NewChatTarget {
        workspace_id: w.id.clone(),
        label: aiden_shared::workspace_name::workspace_display_name(
            &w.id,
            &w.name,
            workspaces.iter().map(|peer| (peer.id.as_str(), peer.name.as_str())),
        ),
    }));
    out
}

/// The trailing New chat button's accessible name on a group header.
#[must_use]
pub fn group_new_chat_label(group_name: &str, chats_group: bool) -> String {
    if chats_group { "New chat without a workspace".to_owned() } else { format!("New chat in {group_name}") }
}

/// A group header's expand/collapse accessible name.
#[must_use]
pub fn group_toggle_label(group_name: &str, expanded: bool) -> String {
    format!("{} {group_name}", if expanded { "Collapse" } else { "Expand" })
}

/// The "Show {n} more" row label.
#[must_use]
pub fn show_more_label(hidden: usize) -> String {
    format!("Show {hidden} more")
}

/// A workspace group overflow (•••) item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupMenuItem {
    /// "New chat".
    NewChat,
    /// "Workspace settings…".
    WorkspaceSettings,
    /// "Open latest chat".
    OpenLatestChat,
    /// "Show in file manager".
    ShowInFileManager,
    /// "Remove…".
    Remove,
    /// "Move up" (Manual sort).
    MoveUp,
    /// "Move down" (Manual sort).
    MoveDown,
}

impl GroupMenuItem {
    /// Label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NewChat => "New chat",
            Self::WorkspaceSettings => "Workspace settings…",
            Self::OpenLatestChat => "Open latest chat",
            Self::ShowInFileManager => "Show in file manager",
            Self::Remove => "Remove…",
            Self::MoveUp => "Move up",
            Self::MoveDown => "Move down",
        }
    }
}

/// What a group's overflow menu offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupMenuInput {
    /// The Chats group (no workspace settings, folder, or removal).
    pub chats_group: bool,
    /// The group has a latest chat.
    pub has_chats: bool,
    /// The workspace has a folder.
    pub has_folder: bool,
    /// Manual sort is active.
    pub manual: bool,
    /// Can move up / down.
    pub can_move: (bool, bool),
}

/// The overflow items in display order; disabled moves are left out.
#[must_use]
pub fn group_menu_items(input: GroupMenuInput) -> Vec<GroupMenuItem> {
    let mut items = vec![GroupMenuItem::NewChat];
    if !input.chats_group {
        items.push(GroupMenuItem::WorkspaceSettings);
    }
    if input.has_chats {
        items.push(GroupMenuItem::OpenLatestChat);
    }
    if !input.chats_group && input.has_folder {
        items.push(GroupMenuItem::ShowInFileManager);
    }
    if !input.chats_group {
        items.push(GroupMenuItem::Remove);
    }
    if input.manual {
        if input.can_move.0 {
            items.push(GroupMenuItem::MoveUp);
        }
        if input.can_move.1 {
            items.push(GroupMenuItem::MoveDown);
        }
    }
    items
}

/// A chat row menu item (v0.1: no Rename with Apple).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatMenuItem {
    /// "Rename".
    Rename,
    /// "Delete" (destructive).
    Delete,
}

/// The chat row menu (••• and right-click), separator between the two.
pub const CHAT_MENU: [ChatMenuItem; 2] = [ChatMenuItem::Rename, ChatMenuItem::Delete];

/// The row ••• button's accessible name.
#[must_use]
pub fn chat_more_label(title: &str) -> String {
    format!("More for {title}")
}

/// A sidebar footer button. v0.1 has no Profile page, so the footer is Settings only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FooterItem {
    /// "Settings".
    Settings,
    /// "Profile" (only with the profile page integration).
    Profile,
}

/// Footer items for the integrations this build ships.
#[must_use]
pub fn footer_items(profile_page: bool) -> Vec<FooterItem> {
    if profile_page { vec![FooterItem::Profile, FooterItem::Settings] } else { vec![FooterItem::Settings] }
}

/// Bulk chat selection (selection bar).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatSelection {
    selected: BTreeSet<String>,
    anchor: Option<String>,
}

impl ChatSelection {
    /// Empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether selection mode is active.
    #[must_use]
    pub fn active(&self) -> bool {
        !self.selected.is_empty()
    }

    /// Selected ids.
    #[must_use]
    pub fn ids(&self) -> Vec<&str> {
        self.selected.iter().map(String::as_str).collect()
    }

    /// Whether `id` is selected.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.selected.contains(id)
    }

    /// ⌘-click: toggle one row and make it the anchor.
    pub fn toggle(&mut self, id: &str) {
        if !self.selected.remove(id) {
            self.selected.insert(id.to_owned());
        }
        self.anchor = Some(id.to_owned());
    }

    /// ⇧-click: select the displayed range from the anchor to `id`.
    pub fn extend_to(&mut self, id: &str, displayed: &[&str]) {
        let Some(end) = displayed.iter().position(|d| *d == id) else { return };
        let start = self.anchor.as_deref().and_then(|a| displayed.iter().position(|d| *d == a)).unwrap_or(end);
        let (lo, hi) = if start <= end { (start, end) } else { (end, start) };
        self.selected.extend(displayed[lo..=hi].iter().map(|s| (*s).to_owned()));
        if self.anchor.is_none() {
            self.anchor = Some(id.to_owned());
        }
    }

    /// Drop ids no longer displayed (deleted or filtered away).
    pub fn retain_displayed(&mut self, displayed: &[&str]) {
        self.selected.retain(|id| displayed.contains(&id.as_str()));
        if self.anchor.as_deref().is_some_and(|a| !displayed.contains(&a)) {
            self.anchor = None;
        }
    }

    /// Esc / Done.
    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    /// The selection bar's count label.
    #[must_use]
    pub fn count_label(&self) -> String {
        format!("{} selected", self.selected.len())
    }
}
