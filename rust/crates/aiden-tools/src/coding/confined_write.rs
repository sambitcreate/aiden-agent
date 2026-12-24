//! Aiden's own writes into a workspace: a text file with `write_file`'s protections, and a
//! generated image.

use std::fs;
use std::path::Path;

use aiden_approvals::coordinator::AbortSignal;

use super::{
    CommitKind, Workspace, WorkspaceObserver, assert_may_write, check_aborted, commit_pinned, err, io_err, pin_root,
    read_preimage, relative, root_changed,
};
use crate::seam::ToolError;

/// `writeConfinedWorkspaceText` options.
#[derive(Default, Clone, Copy)]
pub struct ConfinedWriteOptions<'a> {
    /// `Some(Some(hash))`: the file must still have this content; `Some(None)`: it must not exist.
    pub expected_sha256: Option<Option<&'a str>>,
    /// Default `true`; `false` refuses any link on the path, even one that stays inside.
    pub follow_links: bool,
    /// The call's cancellation.
    pub signal: Option<&'a AbortSignal>,
    /// The test observer (`beforeWriteCommit`).
    pub observer: Option<&'a WorkspaceObserver>,
}

impl<'a> ConfinedWriteOptions<'a> {
    /// The defaults: follow in-root links, no content expectation.
    pub fn new() -> Self {
        Self { expected_sha256: None, follow_links: true, signal: None, observer: None }
    }
}

/// `writeConfinedWorkspaceText`: Aiden's own text file, written with `write_file`'s protections.
pub fn write_confined_workspace_text(
    root: impl AsRef<Path>,
    relative_path: &str,
    text: &str,
    options: ConfinedWriteOptions<'_>,
) -> Result<(), ToolError> {
    let pinned = pin_root(root.as_ref(), None)?;
    let workspace = {
        let mut workspace = Workspace::new(&pinned.lexical);
        workspace.pinned = Some(pinned);
        workspace
    };
    let (full, committed) = if options.follow_links {
        let (_, full) = workspace.resolve_writable(relative_path)?;
        let committed = relative(&workspace.real_root()?, &full);
        (full, committed)
    } else {
        let lexical = workspace.resolve_lexical(relative_path)?;
        let real_root = workspace.real_root()?;
        let rest = lexical.strip_prefix(&workspace.lexical).unwrap_or(Path::new(""));
        let segments: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        if segments.is_empty() {
            return Err(err(format!("Path \"{relative_path}\" is the workspace folder itself.")));
        }
        let mut current = real_root.clone();
        for (index, segment) in segments.iter().enumerate() {
            current = current.join(segment);
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(err(format!(
                            "Path \"{relative_path}\" goes through a link, and this file is only written to a real path."
                        )));
                    }
                    if index < segments.len() - 1 && !meta.is_dir() {
                        return Err(err(format!("Path \"{relative_path}\" goes through a file that isn't a folder.")));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(io_err(&error)),
            }
        }
        if let Some(observer) = options.observer
            && let Some(hook) = &observer.before_write_commit
        {
            hook();
        }
        check_aborted(options.signal, "File write cancelled.")?;
        (current, segments.join("/"))
    };
    assert_may_write(relative_path, &workspace.real_root()?, &full)?;
    let existing = read_preimage(&full, relative_path)?;
    match options.expected_sha256 {
        Some(None) if existing.is_some() => {
            return Err(err(format!("{relative_path} already exists, so it was not replaced.")));
        }
        Some(Some(expected)) if existing.as_ref().is_some_and(|preimage| preimage.sha256 != expected) => {
            return Err(err(format!("{relative_path} changed since it was read, so it was not replaced.")));
        }
        _ => {}
    }
    check_aborted(options.signal, "File write cancelled.")?;
    workspace.real_root()?;
    let pinned = workspace.pinned.as_ref().ok_or_else(root_changed)?;
    commit_pinned(pinned, &committed, existing.as_ref(), text.as_bytes(), CommitKind::Write)
}

/// `writeWorkspaceBinaryFile` options.
#[derive(Default, Clone, Copy)]
pub struct BinaryWriteOptions<'a> {
    /// `Some(false)` is create-only: an existing file is refused.
    pub replace: Option<bool>,
    /// The call's cancellation.
    pub signal: Option<&'a AbortSignal>,
}

/// `writeWorkspaceBinaryFile`: a generated image written inside the workspace, never through a
/// link and never into a hidden folder. Returns the path relative to the folder.
pub fn write_workspace_binary_file(
    root: impl AsRef<Path>,
    supplied_path: &str,
    bytes: &[u8],
    options: BinaryWriteOptions<'_>,
) -> Result<String, ToolError> {
    let pinned = pin_root(root.as_ref(), None)?;
    let workspace = {
        let mut workspace = Workspace::new(&pinned.lexical);
        workspace.pinned = Some(pinned);
        workspace
    };
    check_aborted(options.signal, "File write cancelled.")?;
    let (_, full) = workspace.resolve_writable(supplied_path)?;
    assert_may_write(supplied_path, &workspace.real_root()?, &full)?;
    // The named file itself is never followed: a link there would turn its target into an image.
    let lexical = workspace.resolve_lexical(supplied_path)?;
    if fs::symlink_metadata(&lexical).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(err(format!(
            "{supplied_path} is a link, and a generated image is only written to a real file, never through a link."
        )));
    }
    let existing = read_preimage(&full, supplied_path)?;
    if existing.is_some() && options.replace == Some(false) {
        return Err(err(format!(
            "{supplied_path} already exists, and only the file the approval named may be replaced."
        )));
    }
    check_aborted(options.signal, "File write cancelled.")?;
    let real_root = workspace.real_root()?;
    let relative_path = relative(&real_root, &full);
    // A linked folder can lead into .git or .ssh even when the named path has no hidden folder.
    let parents: Vec<&str> = relative_path.split('/').collect();
    if parents[..parents.len().saturating_sub(1)].iter().any(|segment| segment.starts_with('.')) {
        return Err(err(format!(
            "{supplied_path} leads into a hidden folder (one whose name starts with a dot), where a generated image is never written."
        )));
    }
    let pinned = workspace.pinned.as_ref().ok_or_else(root_changed)?;
    commit_pinned(pinned, &relative_path, existing.as_ref(), bytes, CommitKind::Write)?;
    Ok(relative_path)
}
