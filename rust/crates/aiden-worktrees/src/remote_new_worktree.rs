//! Port of `main/services/aiden-remote-new-worktree.ts`.
//!
//! New worktree for a phone's first message (contract revision 53).
//!
//! A phone has no branch menu, so the worktree starts where a desktop draft's would by default
//! ([`resolve_worktree_defaults`]) and is named from the message. It goes through the desktop's
//! first-message coordinator with a key per chat, so a retry finds the worktree an earlier attempt
//! made instead of making another. Every refusal is a fixed sentence: Remote errors never carry a
//! path or Git's own output.
//!
//! The Remote route layer (`aiden_remote_server::chats::NewWorktrees`) takes three closures; a host
//! builds them from [`RemoteNewWorktrees::create`], [`RemoteNewWorktrees::worktree_branch`] and its
//! own discard, mapping [`RemoteNewWorktreeError`] onto `HostError::service(ErrorCode::parse(
//! error.code.as_str()), error.message, error.status)`. This crate does not depend on the Remote
//! crates, so that adapter lives in the host.

use aiden_approvals::source_workspace::{WorktreeSource, resolve_worktree_source};
use aiden_git::GitBranches;
use aiden_json::{Object, Value};
use thiserror::Error;

use crate::capacity::{InsufficientDiskSpaceError, WorktreeCapacityUnavailableError};
use crate::first_message::{
    FirstMessageWorktreeError, FirstMessageWorktreeFailure, FirstMessageWorktreeInfo, FirstMessageWorktreeRecord,
    FirstMessageWorktreeRequest, FirstMessageWorktreeSettingsChangedError,
};
use crate::params::{DraftWorktreeRepositoryState, is_valid_branch_name, resolve_worktree_defaults};

/// The managed-worktree facts of a saved workspace this service reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteWorktreeManaged {
    /// The repository the worktree was made from.
    pub repository_path: String,
    /// The worktree's branch.
    pub branch: String,
    /// The ownership token written into its Git registration, when saved.
    pub ownership_token: Option<String>,
    /// The worktree's checkout root.
    pub worktree_path: String,
    /// The root project workspace it was made from, when saved.
    pub source_workspace_id: Option<String>,
}

/// The fields of a saved `Workspace` this service reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteWorktreeWorkspace {
    /// The workspace id.
    pub id: String,
    /// Its folder, when it has one.
    pub folder_path: Option<String>,
    /// `ask`, `none`, …
    pub permission: String,
    /// A scratch workspace.
    pub scratch: bool,
    /// The place for chats without a workspace.
    pub no_workspace: bool,
    /// Set when the workspace is itself a managed worktree.
    pub managed_worktree: Option<RemoteWorktreeManaged>,
}

impl RemoteWorktreeWorkspace {
    /// Reads the fields from a stored workspace object (the config store's `Workspace`).
    pub fn from_value(value: &Value) -> Option<Self> {
        let text = |object: &Value, key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
        let managed_worktree = value.get("managedWorktree").and_then(|managed| {
            Some(RemoteWorktreeManaged {
                repository_path: text(managed, "repositoryPath")?,
                branch: text(managed, "branch")?,
                ownership_token: text(managed, "ownershipToken"),
                worktree_path: text(managed, "worktreePath").unwrap_or_default(),
                source_workspace_id: text(managed, "sourceWorkspaceId"),
            })
        });
        Some(Self {
            id: text(value, "id")?,
            folder_path: text(value, "folderPath"),
            permission: text(value, "permission").unwrap_or_default(),
            scratch: value.get("scratch").and_then(Value::as_bool).unwrap_or(false),
            no_workspace: value.get("noWorkspace").and_then(Value::as_bool).unwrap_or(false),
            managed_worktree,
        })
    }

    /// The fields [`resolve_worktree_source`] reads, in the stored spelling.
    fn source_record(&self) -> Value {
        let mut record = Object::new();
        record.insert("id", Value::from(self.id.as_str()));
        if let Some(folder) = &self.folder_path {
            record.insert("folderPath", Value::from(folder.as_str()));
        }
        record.insert("scratch", Value::Bool(self.scratch));
        record.insert("noWorkspace", Value::Bool(self.no_workspace));
        if let Some(managed) = &self.managed_worktree {
            let mut fields = Object::new();
            if let Some(source) = &managed.source_workspace_id {
                fields.insert("sourceWorkspaceId", Value::from(source.as_str()));
            }
            fields.insert("repositoryPath", Value::from(managed.repository_path.as_str()));
            fields.insert("worktreePath", Value::from(managed.worktree_path.as_str()));
            record.insert("managedWorktree", Value::Object(fields));
        }
        Value::Object(record)
    }
}

/// What a coordinator failure was caused by, when the phone hears a sentence of its own for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeCapacityCause {
    /// `InsufficientDiskSpaceError`.
    InsufficientDiskSpace,
    /// `WorktreeCapacityUnavailableError`.
    CapacityUnavailable,
}

impl WorktreeCapacityCause {
    /// Recognises a capacity error from the message it surfaced as (the coordinator's creation
    /// step reports failures as messages).
    pub fn from_message(message: &str) -> Option<Self> {
        let unavailable = WorktreeCapacityUnavailableError.to_string();
        if message.contains(&unavailable) {
            return Some(Self::CapacityUnavailable);
        }
        let insufficient =
            InsufficientDiskSpaceError { available_bytes: 0, required_bytes: 0, reserve_bytes: 0, estimated_bytes: 0 }
                .to_string();
        let prefix = insufficient.split(':').next().unwrap_or_default();
        (!prefix.is_empty() && message.contains(&format!("{prefix}:"))).then_some(Self::InsufficientDiskSpace)
    }
}

/// Why `ensure` failed.
#[derive(Debug)]
pub enum RemoteNewWorktreeEnsureError {
    /// `FirstMessageWorktreeError`, with its `cause` when it was a capacity error.
    Failed(FirstMessageWorktreeError, Option<WorktreeCapacityCause>),
    /// `FirstMessageWorktreeSettingsChangedError`.
    SettingsChanged(Box<FirstMessageWorktreeSettingsChangedError>),
    /// Any other error; `Some` when the error itself was a capacity error.
    Other(Option<WorktreeCapacityCause>),
}

impl From<FirstMessageWorktreeFailure> for RemoteNewWorktreeEnsureError {
    fn from(failure: FirstMessageWorktreeFailure) -> Self {
        match failure {
            FirstMessageWorktreeFailure::Failed(error) => {
                let cause = WorktreeCapacityCause::from_message(&error.message);
                Self::Failed(error, cause)
            }
            FirstMessageWorktreeFailure::SettingsChanged(error) => Self::SettingsChanged(Box::new(error)),
        }
    }
}

/// The wire codes a refusal carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteNewWorktreeErrorCode {
    /// `git_capability_denied`.
    GitCapabilityDenied,
    /// `workspace_unavailable`.
    WorkspaceUnavailable,
}

impl RemoteNewWorktreeErrorCode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitCapabilityDenied => "git_capability_denied",
            Self::WorkspaceUnavailable => "workspace_unavailable",
        }
    }
}

/// `AidenRemoteServiceError(code, message, 409)`: a fixed, path-free sentence.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct RemoteNewWorktreeError {
    /// The wire code.
    pub code: RemoteNewWorktreeErrorCode,
    /// The fixed sentence.
    pub message: String,
    /// The HTTP status (always 409).
    pub status: u16,
}

fn refusal(message: impl Into<String>) -> RemoteNewWorktreeError {
    refusal_with(message, RemoteNewWorktreeErrorCode::GitCapabilityDenied)
}

fn refusal_with(message: impl Into<String>, code: RemoteNewWorktreeErrorCode) -> RemoteNewWorktreeError {
    RemoteNewWorktreeError { code, message: message.into(), status: 409 }
}

fn remote_failure(error: &RemoteNewWorktreeEnsureError, base_ref: &str) -> RemoteNewWorktreeError {
    let cause = match error {
        RemoteNewWorktreeEnsureError::Failed(_, cause) | RemoteNewWorktreeEnsureError::Other(cause) => *cause,
        RemoteNewWorktreeEnsureError::SettingsChanged(_) => None,
    };
    match cause {
        Some(WorktreeCapacityCause::InsufficientDiskSpace) => {
            return refusal(
                "There isn't enough free disk space on your computer for a new worktree. Free some space, then try \
                 again.",
            );
        }
        Some(WorktreeCapacityCause::CapacityUnavailable) => {
            return refusal(
                "Your computer couldn't check its free disk space for a new worktree. Check its storage, then try \
                 again.",
            );
        }
        None => {}
    }
    if let RemoteNewWorktreeEnsureError::Failed(error, _) = error
        && error.phase == "fetching"
    {
        return refusal(format!(
            "Aiden couldn't fetch {base_ref} from its remote on your computer. Check the computer's network, then try \
             again."
        ));
    }
    refusal("Aiden couldn't make the worktree on your computer. Try again, or send without New worktree.")
}

/// `AidenRemoteNewWorktreeDependencies`.
pub trait RemoteNewWorktreeDependencies {
    /// `WorkspaceOperationDocumentOwner`: who the worktree operation belongs to.
    type Owner;
    /// `getWorkspace(workspaceId)`.
    fn get_workspace(&self, workspace_id: &str) -> Option<RemoteWorktreeWorkspace>;
    /// `branches(folderPath)`; an `Err` is never shown to the phone.
    fn branches(&self, folder_path: &str) -> Result<GitBranches, String>;
    /// The first-message coordinator's `ensure(request, seed, owner)`.
    fn ensure(
        &self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        owner: &Self::Owner,
    ) -> Result<FirstMessageWorktreeInfo, RemoteNewWorktreeEnsureError>;
    /// `owner(deviceId)`.
    fn owner(&self, device_id: &str) -> Self::Owner;
    /// The coordinator's record for a key.
    fn record(&self, key: &str) -> Option<FirstMessageWorktreeRecord>;
    /// Every saved workspace, to find the one a managed worktree came from (`stackOnWorktree`).
    /// `None` when the host cannot list them.
    fn list_workspaces(&self) -> Option<Vec<RemoteWorktreeWorkspace>> {
        None
    }
}

/// `AidenRemoteNewWorktreeOptions`: what a chat another chat started asks of its worktree. A
/// phone's New worktree passes none of these.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteNewWorktreeOptions {
    /// The coordinator key; the phone's is `phone-chat:<chatId>`.
    pub key: Option<String>,
    /// A local or remote-tracking branch to start from instead of the default.
    pub base_ref: Option<String>,
    /// An explicit branch name instead of one named from the message.
    pub branch_name: Option<String>,
    /// When the chat's workspace is itself a managed worktree, make the new one from the
    /// workspace it came from, starting at its branch, instead of refusing.
    pub stack_on_worktree: bool,
}

/// `{ workspaceId, branch }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteNewWorktree {
    /// The worktree's workspace.
    pub workspace_id: String,
    /// Its branch.
    pub branch: String,
}

/// `phoneChatWorktreeKey(chatId)`: the coordinator key for a phone chat's worktree.
pub fn phone_chat_worktree_key(chat_id: &str) -> String {
    format!("phone-chat:{chat_id}")
}

fn repository_state(branches: &GitBranches) -> DraftWorktreeRepositoryState {
    DraftWorktreeRepositoryState {
        branches: branches.branches.clone(),
        remote_branches: branches.remote_branches.clone(),
        current: branches.current.clone(),
        default_branch: branches.info.default_branch.clone(),
        has_remote: Some(branches.info.has_remote),
        unborn: branches.info.unborn,
    }
}

/// `createAidenRemoteNewWorktrees(dependencies)`.
#[derive(Debug)]
pub struct RemoteNewWorktrees<D> {
    dependencies: D,
}

/// `createAidenRemoteNewWorktrees(dependencies)`.
pub fn create_remote_new_worktrees<D: RemoteNewWorktreeDependencies>(dependencies: D) -> RemoteNewWorktrees<D> {
    RemoteNewWorktrees { dependencies }
}

impl<D: RemoteNewWorktreeDependencies> RemoteNewWorktrees<D> {
    /// The injected dependencies.
    pub fn dependencies(&self) -> &D {
        &self.dependencies
    }

    /// `worktreeBranch(chatId, workspaceId, key = phoneChatWorktreeKey(chatId))`: the branch of the
    /// worktree an earlier New worktree made for this chat, when the chat's workspace is that
    /// worktree. A record still `pending` counts once its workspace was saved.
    pub fn worktree_branch(&self, chat_id: &str, workspace_id: &str, key: Option<&str>) -> Option<String> {
        let key = key.map_or_else(|| phone_chat_worktree_key(chat_id), str::to_owned);
        let record = self.dependencies.record(&key)?;
        if record.state == "failed" || record.workspace_id != workspace_id {
            return None;
        }
        let managed = self.dependencies.get_workspace(workspace_id)?.managed_worktree?;
        (managed.branch == record.branch && managed.ownership_token.as_deref() == Some(record.ownership_token.as_str()))
            .then_some(managed.branch)
    }

    /// `create(deviceId, sourceWorkspaceId, text, chatId, options)`.
    pub fn create(
        &self,
        device_id: &str,
        source_workspace_id: &str,
        text: &str,
        chat_id: &str,
        options: &RemoteNewWorktreeOptions,
    ) -> Result<RemoteNewWorktree, RemoteNewWorktreeError> {
        let mut source_workspace_id = source_workspace_id.to_owned();
        let mut workspace = self.dependencies.get_workspace(&source_workspace_id);
        let mut stacked_base: Option<String> = None;
        if let Some(current) = &workspace
            && let Some(managed) = &current.managed_worktree
            && options.stack_on_worktree
        {
            // A worktree stacks from its root source workspace, starting at its own branch.
            let workspaces = self.dependencies.list_workspaces().unwrap_or_default();
            let records: Vec<Value> = workspaces.iter().map(RemoteWorktreeWorkspace::source_record).collect();
            let source = match resolve_worktree_source(&current.id, &records) {
                WorktreeSource::Resolved(root) => workspaces.into_iter().find(|candidate| candidate.id == root),
                WorktreeSource::NotWorktree | WorktreeSource::Unresolved => None,
            };
            let Some(source) = source else {
                return Err(refusal_with(
                    "Aiden couldn't find the workspace this worktree came from, so it can't make another worktree \
                     from it.",
                    RemoteNewWorktreeErrorCode::WorkspaceUnavailable,
                ));
            };
            if current.permission == "none" {
                return Err(refusal_with(
                    "This workspace has no folder access, so Aiden can't make a worktree in it.",
                    RemoteNewWorktreeErrorCode::WorkspaceUnavailable,
                ));
            }
            stacked_base = Some(managed.branch.clone());
            source_workspace_id = source.id.clone();
            workspace = Some(source);
        }
        let Some(workspace) = workspace else {
            return Err(no_folder());
        };
        let folder_path = match workspace.folder_path.as_deref() {
            Some(path) if !path.is_empty() && !workspace.scratch => path,
            _ => return Err(no_folder()),
        };
        if workspace.permission == "none" {
            return Err(refusal_with(
                "This workspace has no folder access, so Aiden can't make a worktree in it.",
                RemoteNewWorktreeErrorCode::WorkspaceUnavailable,
            ));
        }
        if workspace.managed_worktree.is_some() {
            return Err(refusal("This chat is already in a worktree."));
        }
        let branches = self
            .dependencies
            .branches(folder_path)
            .map_err(|_| refusal("Aiden couldn't read this workspace's Git branches on your computer. Try again."))?;
        if !branches.info.is_repo {
            return Err(refusal("This workspace isn't a Git repository, so it can't have a worktree."));
        }
        let asked = options.base_ref.clone().or(stacked_base);
        if let Some(branch_name) = &options.branch_name
            && !is_valid_branch_name(branch_name)
        {
            return Err(refusal("That branch name isn't valid in Git. Choose another, or leave it out."));
        }
        if let Some(asked) = &asked
            && !is_valid_branch_name(asked)
        {
            return Err(refusal("That base branch name isn't valid in Git. Choose another, or leave it out."));
        }
        // A stacked worktree starts at the local branch as it is: nothing to fetch.
        let base = resolve_worktree_defaults(
            &repository_state(&branches),
            asked.as_deref(),
            asked.as_ref().map(|_| options.base_ref.is_some()),
        )
        .ok_or_else(|| refusal("This repository has no commits yet, so it can't have a worktree."))?;
        if let Some(asked) = &asked
            && &base.base_ref != asked
        {
            return Err(refusal(format!(
                "Aiden couldn't find the branch {asked} in this repository. Choose an existing branch, or leave it \
                 out."
            )));
        }
        let owner = self.dependencies.owner(device_id);
        let request = FirstMessageWorktreeRequest {
            source_workspace_id,
            base_ref: base.base_ref.clone(),
            from_origin: base.from_origin,
            branch_name: options.branch_name.clone(),
            idempotency_key: options.key.clone().unwrap_or_else(|| phone_chat_worktree_key(chat_id)),
        };
        let info = match self.dependencies.ensure(&request, text, &owner) {
            Ok(info) => info,
            Err(RemoteNewWorktreeEnsureError::SettingsChanged(earlier)) => {
                // The repository's default moved since an earlier attempt made this chat's
                // worktree: use that worktree rather than make a second one.
                let retry = FirstMessageWorktreeRequest {
                    base_ref: earlier.base_ref.clone(),
                    from_origin: earlier.from_origin,
                    branch_name: earlier.requested_branch_name.clone().or(request.branch_name.clone()),
                    ..request
                };
                self.dependencies
                    .ensure(&retry, text, &owner)
                    .map_err(|retry_error| remote_failure(&retry_error, &earlier.base_ref))?
            }
            Err(error) => return Err(remote_failure(&error, &base.base_ref)),
        };
        Ok(RemoteNewWorktree { workspace_id: info.workspace_id, branch: info.branch })
    }
}

fn no_folder() -> RemoteNewWorktreeError {
    refusal_with(
        "This chat's workspace has no folder, so it can't have a worktree.",
        RemoteNewWorktreeErrorCode::WorkspaceUnavailable,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_errors_are_recognised_from_the_messages_creation_reports() {
        let insufficient =
            InsufficientDiskSpaceError { available_bytes: 1, required_bytes: 2, reserve_bytes: 1, estimated_bytes: 1 };
        assert_eq!(
            WorktreeCapacityCause::from_message(&insufficient.to_string()),
            Some(WorktreeCapacityCause::InsufficientDiskSpace)
        );
        assert_eq!(
            WorktreeCapacityCause::from_message(&WorktreeCapacityUnavailableError.to_string()),
            Some(WorktreeCapacityCause::CapacityUnavailable)
        );
        assert_eq!(WorktreeCapacityCause::from_message("fatal: already exists"), None);
    }
}
