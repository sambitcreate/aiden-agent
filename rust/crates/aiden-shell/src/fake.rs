//! In-memory hosts for tests, stories and goldens: a [`FakeShell`] that keeps its chats and
//! workspaces in memory and records every call the shell makes.

use std::path::PathBuf;

use aiden_shell_core::inbox::InboxTriageKind;
use aiden_shell_core::sidebar::organize::{SidebarMachineFilter, SidebarProjectGrouping};
use aiden_shell_core::sidebar::{GroupMenuItem, SidebarWorkspace};
use aiden_ui::platform::Host;
use rune::{KeyEvent, Tx};

use crate::focus_regions::RegionSpec;
use crate::host::{
    ChatTopBarHost, ShellUi, ShellUiAccess, SidebarChat, SidebarData, SidebarHost, SidebarRemoteChatRef,
    SidebarRemoteRows, TopBarData,
};

/// One recorded call.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Open(String),
    NewChat(Option<String>),
    NewChatIn,
    Navigate(String),
    Rename(String, String),
    RenameOpen(String),
    Delete(String),
    AddFolder(PathBuf),
    NewEmptyWorkspace,
    WorkspaceAction(String, GroupMenuItem),
    Retry,
    Persist(String, String),
    Traverse(i32),
    CopyTitle(String),
    MarkRead(String),
    Triage(String, aiden_shell_core::inbox::InboxTriageKind, Option<f64>),
    /// A paired computer's chat, as `host/chat`.
    OpenRemote(String),
    MarkRemoteRead(String),
    RenameRemote(String, String),
    TriageRemote(String, aiden_shell_core::inbox::InboxTriageKind, Option<f64>),
}

/// A shell over in-memory data.
#[derive(Clone, Debug)]
pub struct FakeShell {
    pub ui: ShellUi,
    pub data: SidebarData,
    pub top: TopBarData,
    pub calls: Vec<Call>,
    /// Chats whose delete fails, with the reason.
    pub failing_deletes: Vec<(String, String)>,
    /// A rename failure, when set.
    pub rename_error: Option<String>,
    pub history: (bool, bool),
    pub extra_regions: Vec<RegionSpec>,
    /// Keys the command bridge takes (by their text), with the command each runs.
    pub commands: Vec<(KeyEvent, String)>,
    /// The generated-title reveal the sidebar row draws.
    pub reveal: Option<crate::top_bar_presence::TitleReveal>,
    /// Workspace path formatting when showing workspace paths in the sidebar (`None` = hidden).
    pub workspace_path_format: Option<aiden_theme::WorkspacePathFormat>,
    /// Whether the chat title menu offers "Duplicate chat" (the desktop offers it for an open chat).
    pub duplicate: bool,
    /// NOTE(S-final3): draw a stand-in update banner (keyed `app-update-banner`) in the footer.
    pub update_banner: bool,
    /// Design mode's scope: the open chat's workspace.
    pub scope: Option<String>,
    /// All workspaces was chosen, so the scope is only offered back.
    pub scope_cleared: bool,
    /// Paired computers' rows.
    pub remote: Option<SidebarRemoteRows>,
    /// The workspaces Aiden manages as Git worktrees.
    pub managed_worktrees: Vec<String>,
    /// Apple Foundation Models rename state (`None` = hidden, default for goldens).
    pub apple_rename: Option<crate::host::AppleRenameState>,
    /// Chat ids renamed through "Rename with Apple".
    pub apple_renamed: Vec<String>,
}

impl FakeShell {
    /// A shell in a `viewport` window on `host`, sidebar open at 272.
    pub fn new(host: Host, viewport: (f32, f32)) -> Self {
        Self {
            ui: ShellUi::new(host, viewport, false, 272.0),
            data: SidebarData::default(),
            top: TopBarData::default(),
            calls: Vec::new(),
            failing_deletes: Vec::new(),
            rename_error: None,
            history: (false, false),
            extra_regions: Vec::new(),
            commands: Vec::new(),
            reveal: None,
            workspace_path_format: None,
            duplicate: false,
            update_banner: false,
            scope: None,
            scope_cleared: false,
            remote: None,
            managed_worktrees: Vec::new(),
            apple_rename: None,
            apple_renamed: Vec::new(),
        }
    }

    /// A workspace with a folder.
    pub fn workspace(id: &str, name: &str, at: f64) -> SidebarWorkspace {
        SidebarWorkspace {
            id: id.to_owned(),
            name: name.to_owned(),
            folder_path: Some(format!("/Users/me/{name}")),
            worktree_branch: None,
            no_workspace: false,
            created_at: at,
            updated_at: at,
        }
    }

    pub fn chat(&self, id: &str) -> Option<&SidebarChat> {
        self.data.chats.iter().find(|c| c.id == id)
    }
}

impl ShellUiAccess for FakeShell {
    fn ui(&self) -> &ShellUi {
        &self.ui
    }
    fn ui_mut(&mut self) -> &mut ShellUi {
        &mut self.ui
    }
}

impl SidebarHost for FakeShell {
    fn sidebar(&self) -> &SidebarData {
        &self.data
    }
    fn update_banner(&self) -> Option<rune::El> {
        self.update_banner.then(|| rune::el().key("app-update-banner").w_full().h(120.0))
    }
    fn sidebar_title_reveal(&self) -> Option<&crate::top_bar_presence::TitleReveal> {
        self.reveal.as_ref()
    }
    fn open_chat(&mut self, id: &str, _tx: &mut Tx) {
        self.data.open_chat = Some(id.to_owned());
        self.calls.push(Call::Open(id.to_owned()));
    }
    fn new_chat(&mut self, workspace_id: Option<&str>, _tx: &mut Tx) {
        self.calls.push(Call::NewChat(workspace_id.map(str::to_owned)));
    }
    fn new_chat_in(&mut self, _tx: &mut Tx) {
        self.calls.push(Call::NewChatIn);
    }
    fn navigate(&mut self, path: &str, _tx: &mut Tx) {
        self.data.pathname = path.to_owned();
        self.calls.push(Call::Navigate(path.to_owned()));
    }
    fn rename_chat(&mut self, id: &str, title: &str) -> Result<(), String> {
        self.calls.push(Call::Rename(id.to_owned(), title.to_owned()));
        if let Some(e) = &self.rename_error {
            return Err(e.clone());
        }
        if let Some(c) = self.data.chats.iter_mut().find(|c| c.id == id) {
            c.title = title.to_owned();
        }
        Ok(())
    }
    fn delete_chat(&mut self, id: &str) -> Result<(), String> {
        if let Some((_, reason)) = self.failing_deletes.iter().find(|(f, _)| f == id) {
            return Err(reason.clone());
        }
        self.calls.push(Call::Delete(id.to_owned()));
        self.data.chats.retain(|c| c.id != id);
        Ok(())
    }
    fn add_workspace_folder(&mut self, path: PathBuf, _tx: &mut Tx) {
        self.calls.push(Call::AddFolder(path));
    }
    fn new_empty_workspace(&mut self, _tx: &mut Tx) {
        self.calls.push(Call::NewEmptyWorkspace);
    }
    fn workspace_action(&mut self, workspace_id: &str, item: GroupMenuItem, _tx: &mut Tx) {
        self.calls.push(Call::WorkspaceAction(workspace_id.to_owned(), item));
    }
    fn retry_load(&mut self, _tx: &mut Tx) {
        self.calls.push(Call::Retry);
    }
    fn persist(&mut self, key: &str, value: String) {
        self.calls.push(Call::Persist(key.to_owned(), value));
    }
    fn history(&self) -> (bool, bool) {
        self.history
    }
    fn traverse(&mut self, direction: i32, _tx: &mut Tx) {
        self.calls.push(Call::Traverse(direction));
    }
    fn regions(&self) -> Vec<RegionSpec> {
        self.extra_regions.clone()
    }
    fn command_key(&mut self, ev: &KeyEvent, _tx: &mut Tx) -> bool {
        match self.commands.iter().find(|(k, _)| k.key == ev.key && k.mods == ev.mods) {
            Some((_, command)) => {
                let command = command.clone();
                self.calls.push(Call::Navigate(format!("command:{command}")));
                true
            }
            None => false,
        }
    }
    fn workspace_path_format(&self) -> Option<aiden_theme::WorkspacePathFormat> {
        self.workspace_path_format
    }
    fn scope_workspace_id(&self) -> Option<String> {
        self.scope.clone().filter(|_| !self.scope_cleared)
    }
    fn restorable_scope_workspace_id(&self) -> Option<String> {
        self.scope.clone().filter(|_| self.scope_cleared)
    }
    fn clear_sidebar_scope(&mut self, _tx: &mut Tx) {
        self.scope_cleared = true;
    }
    fn restore_sidebar_scope(&mut self, _tx: &mut Tx) {
        self.scope_cleared = false;
    }
    fn workspace_is_managed_worktree(&self, workspace_id: &str) -> bool {
        self.managed_worktrees.iter().any(|id| id == workspace_id)
    }
    fn mark_chat_read(&mut self, id: &str, _tx: &mut Tx) {
        self.calls.push(Call::MarkRead(id.to_owned()));
    }
    fn triage_chat(&mut self, id: &str, kind: InboxTriageKind, until: Option<f64>, _tx: &mut Tx) {
        self.calls.push(Call::Triage(id.to_owned(), kind, until));
    }
    fn remote_sidebar(&self) -> Option<&SidebarRemoteRows> {
        self.remote.as_ref()
    }
    fn open_remote_chat(&mut self, host_id: &str, chat_id: &str, _tx: &mut Tx) {
        self.calls.push(Call::OpenRemote(format!("{host_id}/{chat_id}")));
    }
    fn mark_remote_chat_read(&mut self, host_id: &str, chat_id: &str, _tx: &mut Tx) {
        self.calls.push(Call::MarkRemoteRead(format!("{host_id}/{chat_id}")));
    }
    fn rename_remote_chat(&mut self, _row: &str, chat: &SidebarRemoteChatRef, title: &str) -> Result<(), String> {
        self.calls.push(Call::RenameRemote(format!("{}/{}", chat.host_id, chat.chat_id), title.to_owned()));
        Ok(())
    }
    fn triage_remote_chat(
        &mut self,
        host_id: &str,
        chat_id: &str,
        kind: InboxTriageKind,
        until: Option<f64>,
        _tx: &mut Tx,
    ) {
        self.calls.push(Call::TriageRemote(format!("{host_id}/{chat_id}"), kind, until));
    }
    fn set_machine_filter(&mut self, filter: SidebarMachineFilter) {
        if let Some(remote) = &mut self.remote {
            remote.machines.filter = filter;
        }
    }
    fn set_project_grouping(&mut self, grouping: SidebarProjectGrouping) {
        if let Some(remote) = &mut self.remote {
            remote.machines.grouping = grouping;
        }
    }
    fn apple_rename_state(&self) -> Option<crate::host::AppleRenameState> {
        self.apple_rename.clone()
    }
    fn rename_chat_with_apple(&mut self, id: &str, _tx: &mut Tx) {
        self.apple_renamed.push(id.to_owned());
    }
}

impl ChatTopBarHost for FakeShell {
    fn top_bar(&self) -> &TopBarData {
        &self.top
    }
    fn rename_open_chat(&mut self, title: &str) -> Result<(), String> {
        self.calls.push(Call::RenameOpen(title.to_owned()));
        if let Some(e) = &self.rename_error {
            return Err(e.clone());
        }
        self.top.title = title.to_owned();
        Ok(())
    }
    fn can_duplicate_chat(&self) -> bool {
        self.duplicate
    }
    fn copy_title(&mut self, tx: &mut Tx) {
        let title = self.top.title.clone();
        self.calls.push(Call::CopyTitle(title.clone()));
        tx.copy(title);
    }
}
