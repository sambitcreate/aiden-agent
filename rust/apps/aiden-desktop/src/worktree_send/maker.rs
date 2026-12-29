//! `createAidenRemoteNewWorktrees` dependencies (TS `aiden-remote-service-main.ts`) for a paired
//! phone's New worktree and a started chat's: `config.json` workspaces, Git branches, and the
//! window's first-message coordinator with its ledger.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_git::GitService;
use aiden_worktrees::{FirstMessageWorktreeInfo, FirstMessageWorktreeRecord, FirstMessageWorktreeRequest};

use super::{ensure_remote_first_message_worktree, first_message_worktree_record};

/// What making a first message's worktree needs of the app.
#[derive(Clone)]
pub(crate) struct WorktreeMaker {
    pub stores: Arc<PortableConfigStores>,
    /// `Services.git` in the window: creation and rollback invalidate the shared display cache.
    pub git: Arc<GitService>,
    pub setup: crate::worktree_delete::setup::WorktreeSetup,
    pub user_data: PathBuf,
    pub ids: Arc<dyn aiden_core::IdSource>,
    pub clock: Arc<dyn aiden_core::Clock>,
}

impl aiden_worktrees::RemoteNewWorktreeDependencies for WorktreeMaker {
    type Owner = ();

    fn get_workspace(&self, workspace_id: &str) -> Option<aiden_worktrees::RemoteWorktreeWorkspace> {
        let workspace = self.stores.get_workspace(workspace_id).ok().flatten()?;
        aiden_worktrees::RemoteWorktreeWorkspace::from_value(&workspace)
    }

    fn branches(&self, folder_path: &str) -> Result<aiden_git::GitBranches, String> {
        self.git.branches(Path::new(folder_path), None).map_err(|error| error.message)
    }

    fn ensure(
        &self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        _owner: &(),
    ) -> Result<FirstMessageWorktreeInfo, aiden_worktrees::RemoteNewWorktreeEnsureError> {
        ensure_remote_first_message_worktree(self.clone(), request, seed).map_err(|failure| (*failure).into())
    }

    fn owner(&self, _device_id: &str) {}

    fn record(&self, key: &str) -> Option<FirstMessageWorktreeRecord> {
        first_message_worktree_record(&self.user_data, Arc::clone(&self.clock), key)
    }

    fn list_workspaces(&self) -> Option<Vec<aiden_worktrees::RemoteWorktreeWorkspace>> {
        let workspaces = self.stores.list_workspaces().ok()?;
        Some(workspaces.iter().filter_map(aiden_worktrees::RemoteWorktreeWorkspace::from_value).collect())
    }
}
