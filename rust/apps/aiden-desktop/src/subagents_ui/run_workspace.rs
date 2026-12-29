//! The workspace a helper that is run again, or moved to the background, works in, and whether it may
//! still work there.

use std::path::Path;
use std::sync::{Arc, Weak};

use aiden_subagent_tools::background::launch::LiveSubagentWorkspace;
use aiden_subagent_tools::file_mutation::workspace_write::{ManagedWorktreeInfo, WorkspaceRecord};
use aiden_subagents::supervisor::BoxFuture;

use super::super::super::DesktopSubagentRuntime;

/// An answer for the run or workspace of an id.
type Lookup<T> = Arc<dyn Fn(String) -> BoxFuture<'static, Option<T>> + Send + Sync>;

/// TS `validateWorkspace: assertManagedWorktreeAdmission` of a re-run or a detach.
pub(super) fn workspace_admission(
    runtime: &Weak<DesktopSubagentRuntime>,
) -> Arc<dyn Fn(LiveSubagentWorkspace) -> BoxFuture<'static, Result<(), String>> + Send + Sync> {
    let runtime = runtime.clone();
    Arc::new(move |workspace: LiveSubagentWorkspace| {
        let runtime = runtime.clone();
        Box::pin(async move {
            let runtime = runtime.upgrade().ok_or_else(|| aiden_worktrees::UNAVAILABLE.to_owned())?;
            runtime.subagent_tools.validate_workspace(&workspace.id, workspace.folder_path.as_deref()).await
        })
    })
}

/// A saved workspace, in the folder the helper works in, as launches and re-runs state it.
pub(super) fn live_workspace_from_record(record: &WorkspaceRecord) -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: record.id.clone(),
        name: record.name.clone(),
        folder_path: record.folder_path.clone(),
        permission: super::super::workspace_permission_str(record.permission).to_owned(),
        managed_worktree: record.managed_worktree.clone(),
        created_at: record.updated_at,
        updated_at: record.updated_at,
    }
}

/// The saved workspace now, in the folder `root` the helper works in; none once it was removed.
pub(super) fn current_workspace(
    runtime: &Weak<DesktopSubagentRuntime>,
    root: Option<&Path>,
) -> Lookup<LiveSubagentWorkspace> {
    let (runtime, root) = (runtime.clone(), root.map(Path::to_path_buf));
    Arc::new(move |workspace_id: String| {
        let found = runtime.upgrade().and_then(|rt| {
            rt.subagent_tools.workspace_object(&workspace_id)?;
            rt.subagent_tools.resolve_workspace_record(&workspace_id, root.as_deref())
        });
        Box::pin(async move { found.as_ref().map(live_workspace_from_record) })
    })
}

/// The worktree a run was given of its own.
pub(super) fn worktree_record(runtime: &DesktopSubagentRuntime) -> Lookup<ManagedWorktreeInfo> {
    let manager = runtime.subagent_tools.worktree_manager();
    Arc::new(move |run_id: String| {
        let manager = manager.clone();
        Box::pin(async move {
            let record = manager?.get_record(&run_id).await.ok().flatten()?;
            Some(record.managed_worktree.info())
        })
    })
}
