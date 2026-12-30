//! `readByPath` (contract revision 77): a phone opens a file linked in a chat in one step.
//!
//! The answer is what the file list would lead to and no more: the same folders are left out, a
//! link never leads outside the project or into `.git`, and the text is read under the same limits.

use std::path::{Component, Path};

use aiden_json::Value;
use aiden_remote_proto::ErrorCode;
use aiden_worktrees::file_io::read_confined_file;

use super::{AidenRemoteFileService, FileScope, file_document, safe_display_path};
use crate::error::{HostError, HostResult};
use crate::handles::{HandleCode, HandleError, HandleKind, HandleResource, IssueOptions};
use crate::workspace_files::{
    FileIdentity, MAX_INDEX_DEPTH, decode_workspace_file_text, map_snapshot_read_error, read_workspace_file,
    skip_directory,
};
use crate::workspaces::workspace_revision;

/// Whether the file list would show a file at `segments`.
fn listable<'a>(segments: impl Iterator<Item = &'a str>) -> bool {
    let mut depth = 0;
    for segment in segments {
        depth += 1;
        if matches!(segment, "" | "." | "..") || segment.eq_ignore_ascii_case(".git") || skip_directory(segment) {
            return false;
        }
    }
    (1..=MAX_INDEX_DEPTH).contains(&depth)
}

/// The same rule for where the file really is, below the project's folder.
fn really_listable(root: &str, file: &str) -> bool {
    let Ok(relative) = Path::new(file).strip_prefix(root) else { return false };
    let segments: Option<Vec<&str>> = relative
        .components()
        .map(|component| match component {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    segments.is_some_and(|segments| listable(segments.into_iter()))
}

fn path_unavailable() -> HostError {
    HostError::service(ErrorCode::WorkspaceUnavailable, "This workspace file path is not available.", 409)
}

/// Only a full handle table is named; every other reason is a file that cannot be read.
fn refused(error: HandleError) -> HostError {
    match error {
        HandleError(HandleCode::Capacity) => error.map(HandleResource::File),
        _ => map_snapshot_read_error(),
    }
}

impl AidenRemoteFileService {
    /// `readByPath(deviceId, workspaceId, relativePath)`: the text at `relative_path`, with an id that
    /// `read` and `write` take.
    pub fn read_by_path(&self, device_id: &str, workspace_id: &str, relative_path: &str) -> HostResult<Value> {
        let display_path = safe_display_path(relative_path, FileScope::Workspace)?;
        if display_path.contains('\\') || !listable(display_path.split('/')) {
            return Err(path_unavailable());
        }
        let owner = self.owners.owner(device_id);
        self.application
            .run(owner.as_ref(), device_id, workspace_id, &mut |resolved, aborted| {
                let folder = &resolved.folder_path;
                let root = self.root_identity(&resolved.workspace, folder).map_err(refused)?;
                let revision = workspace_revision(&resolved.workspace);
                let mut claims = self
                    .claims(device_id, workspace_id, folder, &revision, &display_path, &self.snapshot_id())
                    .map_err(refused)?;
                // A pipe or a device would never finish reading.
                if !std::fs::metadata(&claims.canonical_path).is_ok_and(|found| found.is_file()) {
                    return Err(map_snapshot_read_error());
                }
                if !really_listable(&claims.canonical_root_path, &claims.canonical_path) {
                    return Err(path_unavailable());
                }
                let file =
                    FileIdentity { device: claims.filesystem_device.clone(), inode: claims.filesystem_inode.clone() };
                let (content, version) = if cfg!(target_os = "macos") {
                    let read = read_confined_file(&root, &display_path, Some(&file.device), Some(&file.inode))
                        .map_err(|_| map_snapshot_read_error())?;
                    claims.confined_root_device = Some(root.device.clone());
                    claims.confined_root_inode = Some(root.inode.clone());
                    let content = decode_workspace_file_text(&read.content, &display_path)
                        .map_err(|_| map_snapshot_read_error())?;
                    (content, read.digest)
                } else {
                    let read = read_workspace_file(Path::new(folder), &display_path, Some(&file), None)
                        .map_err(|_| map_snapshot_read_error())?;
                    (read.content, read.version)
                };
                let after = self.root_identity(&resolved.workspace, folder).map_err(refused)?;
                if aborted() || after.device != root.device || after.inode != root.inode {
                    return Err(map_snapshot_read_error());
                }
                let id = self
                    .handles
                    .issue(
                        HandleKind::File,
                        &claims,
                        &IssueOptions { protected_document: true, ..IssueOptions::default() },
                    )
                    .map_err(refused)?;
                Ok(file_document(&id, &display_path, &content, &version))
            })
            .map_err(|error| if error.code().is_some() { error } else { map_snapshot_read_error() })
    }
}
