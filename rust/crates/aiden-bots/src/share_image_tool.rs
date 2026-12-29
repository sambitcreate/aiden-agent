//! The `share_image` tool pinned to one Bot's managed home: `main/services/share-image-tool.ts` with
//! `scopeToWorkspace` and `expectedWorkspaceIdentity`.
//!
//! Reading, its time limit, the size and format checks, and the result are
//! `aiden_tools::share_image`'s. This module adds the Bot's boundary: the folder must still be the authorized directory before and after the
//! read, and an image must come from inside it. Nothing is handed to `share` until both hold.

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_tools::foreground::ReadScope;
use aiden_tools::seam::{ToolError, ToolSpec};
use aiden_tools::share_image::{ImageBoundary, ShareImageFn, ShareImageOptions, share_image_tool};

use crate::managed_workspace::BotManagedWorkspaceIncarnation;

const FOLDER_CHANGED: &str = "The authorized image folder changed during this response.";
const OUTSIDE_FOLDER: &str = "Bot images must come from this Bot's folder.";

/// What the host provides.
#[derive(Clone)]
pub struct BotShareImageToolOptions {
    /// The Bot's managed home.
    pub workspace_root: PathBuf,
    /// The directory the Bot was authorized for; a replacement is refused.
    pub expected_workspace_identity: Option<BotManagedWorkspaceIncarnation>,
    /// Where a verified image goes.
    pub share: ShareImageFn,
    /// `bot:<id>`: one stuck read holds up only this Bot.
    pub reads: ReadScope,
}

/// `verifyScopedWorkspace`: the canonical home, still the authorized directory.
fn verify_home(options: &BotShareImageToolOptions) -> Result<PathBuf, ToolError> {
    let changed = || ToolError::new(FOLDER_CHANGED);
    let canonical = fs::canonicalize(&options.workspace_root).map_err(|_| changed())?;
    let metadata = fs::metadata(&canonical).map_err(|_| changed())?;
    let same = options.expected_workspace_identity.as_ref().is_none_or(|expected| {
        metadata.dev().to_string() == expected.device && metadata.ino().to_string() == expected.inode
    });
    if metadata.is_dir() && same { Ok(canonical) } else { Err(changed()) }
}

/// Where a request really lands, refusing anything outside `home`. `None` when it does not exist; the
/// shared tool then reports that.
fn contained_target(home: &Path, requested: &Path) -> Result<Option<PathBuf>, ToolError> {
    match fs::canonicalize(requested) {
        Ok(target) if target.starts_with(home) && target != home => Ok(Some(target)),
        Ok(_) => Err(ToolError::new(OUTSIDE_FOLDER)),
        Err(_) => Ok(None),
    }
}

/// `createShareImageTool` with a Bot's workspace-only path contract.
pub fn bot_share_image_tool(options: BotShareImageToolOptions) -> ToolSpec {
    let mut shared = ShareImageOptions::new(options.workspace_root.clone(), Arc::clone(&options.share));
    shared.reads = options.reads.clone();
    let (before, after) = (options.clone(), options);
    shared.boundary = Some(ImageBoundary {
        locate: Arc::new(move |supplied| {
            let home = verify_home(&before)?;
            let requested = home.join(supplied);
            Ok(contained_target(&home, &requested)?.unwrap_or(requested))
        }),
        recheck: Arc::new(move |read| {
            // A folder swapped for a link while the image was read would now resolve elsewhere.
            let home = verify_home(&after)?;
            if contained_target(&home, read)?.as_deref() == Some(read) {
                Ok(())
            } else {
                Err(ToolError::new(OUTSIDE_FOLDER))
            }
        }),
    });
    share_image_tool(shared)
}
