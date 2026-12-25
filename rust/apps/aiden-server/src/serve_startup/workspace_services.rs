//! What a paired phone does in this server's workspaces: files, Git and managed worktrees, and the
//! Git facts its workspace list shows (`packages/cli/src/remote.ts`). Everything runs as an
//! operation its phone owns, on the workspaces the control command changes, so removing the phone
//! or closing the workspace stops it.

use std::path::Path;
use std::sync::Arc;

use aiden_approvals::approval_mode::ApprovalMode;
use aiden_core::{EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};
use aiden_remote_host::files::{AidenRemoteFileService, WorkspaceEnvironmentService, WorkspaceOwnerRegistry};
use aiden_remote_host::git::{RemoteGitOptions, RemoteGitService};
use aiden_remote_host::handles::{HandleStore, SystemFilesystem};
use aiden_remote_host::operations::OperationLedger;
use aiden_remote_host::workspace_application::RemoteGitApplication;
use aiden_remote_host::workspaces::{WorkspaceGitSummaries, WorkspaceGitSummary, project_workspace};
use aiden_remote_host::{HostError, HostResult};
use aiden_worktrees::ManagedWorktreeRecord;
use aiden_worktrees::remote_git_cache::RemoteWorkspaceGitCache;

use super::DaemonChats;
use super::workspaces::CliWorkspaceRuntime;
use super::worktrees::{ServeWorktrees, worktree_is_usable};

/// `createCliGitService`: Git as this server runs it.
pub(super) fn serve_git(env: &EnvSnapshot) -> Arc<aiden_git::GitService> {
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
    let platform =
        if cfg!(target_os = "macos") { aiden_git::ExecPlatform::Darwin } else { aiden_git::ExecPlatform::Linux };
    Arc::new(aiden_worktrees::git_remover::with_native_remover(aiden_git::GitService::new(
        aiden_git::GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: env.clone(),
            platform,
            clock: Arc::clone(&clock),
            resolver: Arc::new(aiden_git::GitExecutableResolver::system(clock)),
        },
    )))
}

/// The workspaces the paired desktops' `/host/events` feed lists. `repositoryIdentity` names a
/// repository whose status was read before; it never runs Git.
pub(super) fn feed_rows(workspaces: &CliWorkspaceRuntime, git: &aiden_git::GitService) -> HostResult<Vec<Value>> {
    let rows = workspaces.service.list().map_err(HostError::msg)?;
    Ok(rows
        .iter()
        .map(|workspace| {
            let mut row = project_workspace(workspace, ApprovalMode::Ask, None);
            let folder = workspace.get("folderPath").and_then(Value::as_str);
            let identity = folder.and_then(|folder| git.cached_repository_identity(Path::new(folder)));
            if let (Some(identity), Some(row)) = (identity, row.as_object_mut()) {
                let mut repository = Object::new();
                repository.insert("canonicalKey", identity.canonical_key.into());
                repository.insert("relativePath", identity.relative_path.into());
                row.insert("repository", Value::Object(repository));
            }
            row
        })
        .collect())
}

/// `gitSummaries: new AidenRemoteWorkspaceGitCache({ read: git.gitWorkspaceSummary })`.
struct Summaries(Arc<RemoteWorkspaceGitCache>);

impl WorkspaceGitSummaries for Summaries {
    fn peek(&self, folder_path: &str) -> Option<WorkspaceGitSummary> {
        self.0.peek(folder_path).map(|summary| WorkspaceGitSummary {
            is_repo: summary.is_repo,
            branch: summary.branch,
            uncommitted: summary.uncommitted,
        })
    }
}

/// The summaries behind a phone's workspace list.
pub(super) fn summaries(git: &Arc<aiden_git::GitService>) -> Arc<dyn WorkspaceGitSummaries> {
    Arc::new(Summaries(Arc::new(RemoteWorkspaceGitCache::with_git_service(Arc::clone(git)))))
}

/// `assertManagedWorktreeAdmission`: a managed worktree is used only while its checkout is still
/// the one Aiden made.
fn assert_worktree_admission(git: &aiden_git::GitService, workspace: &Object) -> HostResult<()> {
    if workspace.get("managedWorktree").is_none_or(Value::is_null) {
        return Ok(());
    }
    let managed = ManagedWorktreeRecord::from_workspace(&Value::Object(workspace.clone()));
    let usable = managed.is_some_and(|managed| worktree_is_usable(git, &managed).unwrap_or(false));
    if usable { Ok(()) } else { Err(HostError::msg("The managed worktree identity is no longer usable.")) }
}

/// What [`build`] works on.
pub(super) struct WorkspaceServicesDeps<'a> {
    pub(super) instance_id: String,
    pub(super) workspaces: &'a Arc<CliWorkspaceRuntime>,
    pub(super) chats: &'a Arc<DaemonChats>,
    pub(super) git: &'a Arc<aiden_git::GitService>,
    /// The phones' owners, which go with their phones.
    pub(super) owners: &'a Arc<WorkspaceOwnerRegistry>,
    pub(super) operations: &'a OperationLedger,
    pub(super) now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// `files` and `git` of the Remote API.
pub(super) fn build(deps: WorkspaceServicesDeps<'_>) -> (Arc<AidenRemoteFileService>, Arc<RemoteGitService>) {
    let WorkspaceServicesDeps { instance_id, workspaces, chats, git, owners, operations, now } = deps;
    let host = &workspaces.host;
    let environment = Arc::new(WorkspaceEnvironmentService::new(
        Arc::clone(workspaces) as _,
        Arc::clone(&host.operations),
        {
            let mutations = Arc::clone(&host.mutations);
            Arc::new(move |id| mutations.is_changing(Some(id)))
        },
        {
            let git = Arc::clone(git);
            Arc::new(move |workspace| assert_worktree_admission(&git, workspace))
        },
        Arc::new(SystemFilesystem),
    ));
    let files = Arc::new(AidenRemoteFileService::new(
        instance_id,
        Arc::clone(&environment) as _,
        Arc::clone(owners),
        Arc::new(HandleStore::new()),
        Arc::new(SystemFilesystem),
        Arc::clone(&now),
    ));
    let worktrees = Arc::new(ServeWorktrees {
        workspaces: Arc::clone(host),
        environment: Arc::clone(&environment),
        git: Arc::clone(git),
        chats: Arc::clone(chats),
    });
    let remote_git = Arc::new(RemoteGitService::new(RemoteGitOptions {
        application: Arc::new(RemoteGitApplication::new(environment, Arc::clone(git), Arc::clone(owners))),
        owners: Arc::clone(owners),
        worktrees: Some(worktrees),
        list_workspaces: {
            let (workspaces, git) = (Arc::clone(workspaces), Arc::clone(git));
            Arc::new(move || {
                let mut listed = workspaces.service.list().map_err(HostError::msg)?;
                listed.retain(|workspace| assert_worktree_admission(&git, workspace).is_ok());
                Ok(listed)
            })
        },
        idempotency: operations.ledger.clone(),
        persist_idempotency: Some(Arc::clone(&operations.persist)),
        now,
        on_pushed: None,
    }));
    (files, remote_git)
}
