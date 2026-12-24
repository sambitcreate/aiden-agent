//! `aiden_manage_workspaces`.

use std::path::Path;
use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::chats::Privilege;
use aiden_chat_orchestration::app_tools::workspaces::{
    Capability, ManagedWorkspace, WorkspaceManagePort, WorktreeSafety,
};
use aiden_git::CancelToken;
use aiden_json::{Object, Value, json};
use aiden_worktrees::managed_git::ManagedWorktreeGit;

use super::super::commit::{strings, update_workspace_list};
use super::super::host::{AppAction, Host, StopLink, text};
use super::record;

/// The saved workspaces.
pub struct WorkspacePort {
    pub host: Arc<Host>,
}

fn hidden(workspace: &Object) -> bool {
    workspace.get("noWorkspace") == Some(&Value::Bool(true))
}

fn managed(workspace: &Object) -> Option<ManagedWorkspace> {
    if hidden(workspace) {
        return None;
    }
    let worktree = workspace.get("managedWorktree").and_then(Value::as_object);
    Some(ManagedWorkspace {
        id: text(workspace, "id")?.to_owned(),
        name: text(workspace, "name").unwrap_or_default().to_owned(),
        folder_path: text(workspace, "folderPath").map(str::to_owned),
        permission: Privilege::parse(text(workspace, "permission").unwrap_or("none")),
        is_managed_worktree: worktree.is_some(),
        worktree_branch: worktree.and_then(|worktree| text(worktree, "branch")).map(str::to_owned),
        disabled_mcp_server_ids: strings(workspace.get("disabledMcpServerIds")),
        disabled_skills: strings(workspace.get("disabledSkills")),
    })
}

impl WorkspaceManagePort for WorkspacePort {
    fn list(&self) -> Result<Vec<ManagedWorkspace>, String> {
        Ok(self.host.workspaces()?.iter().filter_map(managed).collect())
    }

    fn workspace(&self, id: &str) -> Result<Option<ManagedWorkspace>, String> {
        Ok(self.host.workspace(id)?.as_ref().and_then(managed))
    }

    fn switch(&self, id: &str, _signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.host.check(AppAction::Open)?;
        let chats = self.host.chats.list_regular(Some(id)).map_err(|error| error.to_string())?;
        match chats.first().and_then(|chat| text(chat, "id")) {
            Some(chat) => self.host.open_chat(chat.to_owned()),
            None => Ok(json!({ "status": "unavailable" })),
        }
    }

    fn worktrees(&self, workspace_id: &str, signal: Option<&AbortSignal>) -> Result<Vec<Value>, String> {
        let workspace = self.host.workspace(workspace_id)?;
        let Some(folder) = workspace.as_ref().and_then(|workspace| text(workspace, "folderPath")) else {
            return Ok(Vec::new());
        };
        let cancel = CancelToken::new();
        let stop = cancel.clone();
        let _link = StopLink::new(signal, move || stop.cancel());
        let found = self.host.git.worktrees(Path::new(folder), Some(&cancel)).map_err(|error| error.to_string())?;
        Ok(found
            .iter()
            .map(|worktree| {
                record([
                    ("path", Some(worktree.path.to_string_lossy().as_ref().into())),
                    ("branch", worktree.branch.as_deref().map(Value::from)),
                    ("head", Some(worktree.head.as_str().into())),
                    ("isMain", Some(worktree.current.into())),
                ])
            })
            .collect())
    }

    fn worktree_safety(
        &self,
        workspace_id: &str,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<WorktreeSafety>, String> {
        let workspace = self.host.workspace(workspace_id)?;
        let Some(worktree) = workspace.as_ref().and_then(|it| it.get("managedWorktree")).and_then(Value::as_object)
        else {
            return Ok(None);
        };
        let field = |name: &str| text(worktree, name).unwrap_or_default();
        let (repository, folder) = (Path::new(field("repositoryPath")), Path::new(field("worktreePath")));
        let cancel = CancelToken::new();
        let stop = cancel.clone();
        let _link = StopLink::new(signal, move || stop.cancel());
        let dirty = ManagedWorktreeGit::new(&self.host.git).managed_worktree_dirty_state(repository, folder);
        let unpushed = self.host.git.managed_worktree_unpushed_commits(repository, field("branch"), Some(&cancel));
        // A check that failed says so: nothing here may read as "safe to remove".
        let check_failed = dirty.is_err() || unpushed.is_err();
        let uncommitted = dirty.map_or(0, |state| state.uncommitted);
        Ok(Some(WorktreeSafety {
            dirty: uncommitted > 0,
            uncommitted,
            unpushed: unpushed.map_or(0, |count| usize::try_from(count).unwrap_or(usize::MAX)),
            check_failed,
        }))
    }

    fn disable(&self, workspace_id: &str, kind: Capability, target: &str) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let workspace = self
            .host
            .workspace(workspace_id)?
            .filter(|workspace| !hidden(workspace))
            .ok_or_else(|| format!("Workspace \"{workspace_id}\" was not found."))?;
        let field = match kind {
            Capability::Mcp => "disabledMcpServerIds",
            Capability::Skill => "disabledSkills",
        };
        let mut disabled = strings(workspace.get(field));
        if !disabled.iter().any(|entry| entry == target) {
            disabled.push(target.to_owned());
        }
        let id = workspace_id.to_owned();
        self.host.window.call(move |s| update_workspace_list(s, &id, field, disabled))?;
        Ok(json!({ "disabled": true, "workspaceId": workspace_id, "targetId": target }))
    }
}
