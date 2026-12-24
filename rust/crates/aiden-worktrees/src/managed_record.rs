//! The persisted `workspace.managedWorktree` record (`main/services/types.ts`).

use std::path::{Path, PathBuf};

use aiden_json::{Object, Value};

use crate::application_service::Workspace;

/// A persisted `managedWorktree` record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedWorktreeRecord {
    /// The root project workspace, never an intermediate worktree. Its Block and Ask rules also
    /// answer here. Absent on records written before it was saved.
    pub source_workspace_id: Option<String>,
    /// Source repository.
    pub repository_path: PathBuf,
    /// Checkout root.
    pub worktree_path: PathBuf,
    /// Branch.
    pub branch: String,
    /// Admin dir.
    pub worktree_git_dir: Option<PathBuf>,
    /// Ownership token.
    pub ownership_token: Option<String>,
    /// Device.
    pub worktree_device: Option<u64>,
    /// Inode.
    pub worktree_inode: Option<u64>,
    /// The commit it started at.
    pub created_from_head: Option<String>,
    /// Provisioned ignored files.
    pub provisioned_files: Option<Vec<String>>,
}

impl ManagedWorktreeRecord {
    /// Read `workspace.managedWorktree`.
    pub fn from_workspace(workspace: &Workspace) -> Option<Self> {
        let managed = workspace.get("managedWorktree")?.as_object()?;
        let text = |key: &str| managed.get(key).and_then(Value::as_str).map(str::to_owned);
        let number = |key: &str| managed.get(key).and_then(Value::as_f64).filter(|n| *n >= 0.0).map(|n| n as u64);
        Some(Self {
            source_workspace_id: text("sourceWorkspaceId").filter(|id| !id.trim().is_empty()),
            repository_path: PathBuf::from(text("repositoryPath")?),
            worktree_path: PathBuf::from(text("worktreePath")?),
            branch: text("branch")?,
            worktree_git_dir: text("worktreeGitDir").map(PathBuf::from),
            ownership_token: text("ownershipToken"),
            worktree_device: number("worktreeDevice"),
            worktree_inode: number("worktreeInode"),
            created_from_head: text("createdFromHead"),
            provisioned_files: managed
                .get("provisionedFiles")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()),
        })
    }

    /// The record as stored.
    pub fn to_value(&self) -> Value {
        let mut managed = Object::new();
        if let Some(source) = &self.source_workspace_id {
            managed.insert("sourceWorkspaceId", Value::from(source.as_str()));
        }
        managed.insert("repositoryPath", path_value(&self.repository_path));
        managed.insert("worktreePath", path_value(&self.worktree_path));
        managed.insert("branch", Value::from(self.branch.as_str()));
        if let Some(dir) = &self.worktree_git_dir {
            managed.insert("worktreeGitDir", path_value(dir));
        }
        if let Some(token) = &self.ownership_token {
            managed.insert("ownershipToken", Value::from(token.as_str()));
        }
        if let Some(device) = self.worktree_device {
            managed.insert("worktreeDevice", Value::Number(device as f64));
        }
        if let Some(inode) = self.worktree_inode {
            managed.insert("worktreeInode", Value::Number(inode as f64));
        }
        if let Some(head) = &self.created_from_head {
            managed.insert("createdFromHead", Value::from(head.as_str()));
        }
        if let Some(files) = &self.provisioned_files {
            managed.insert(
                "provisionedFiles",
                Value::Array(files.iter().map(|file| Value::from(file.as_str())).collect()),
            );
        }
        Value::Object(managed)
    }
}

pub(crate) fn path_value(path: &Path) -> Value {
    Value::from(path.to_string_lossy().into_owned())
}
