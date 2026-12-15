//! The `share_image` tool pinned to one Bot's managed home: `main/services/share-image-tool.ts` with
//! `scopeToWorkspace` and `expectedWorkspaceIdentity`.
//!
//! Reading, the size and format checks, and the result are `aiden_tools::share_image`'s. This module
//! adds the Bot's boundary: the folder must still be the authorized directory before and after the
//! read, and an image must come from inside it. Nothing is handed to `share` until both hold.

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use aiden_tools::seam::{ToolCall, ToolError, ToolSpec};
use aiden_tools::share_image::{ShareImageOptions, SharedImage, share_image_tool};

use crate::managed_workspace::BotManagedWorkspaceIncarnation;

const FOLDER_CHANGED: &str = "The authorized image folder changed during this response.";
const OUTSIDE_FOLDER: &str = "Bot images must come from this Bot's folder.";

/// Places a verified image at the call's row; an error fails the call.
pub type BotShareImageFn = Arc<dyn Fn(SharedImage, &str) -> Result<(), String> + Send + Sync>;

/// What the host provides.
#[derive(Clone)]
pub struct BotShareImageToolOptions {
    /// The Bot's managed home.
    pub workspace_root: PathBuf,
    /// The directory the Bot was authorized for; a replacement is refused.
    pub expected_workspace_identity: Option<BotManagedWorkspaceIncarnation>,
    /// Where a verified image goes.
    pub share: BotShareImageFn,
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
    let mut tool = share_image_tool(ShareImageOptions::new(options.workspace_root.clone(), Arc::new(|_, _| {})));
    tool.execute = Arc::new(move |call, signal| {
        let supplied = call.arguments.as_object().and_then(|args| args.get("path")).and_then(Value::as_str);
        let Some(supplied) = supplied.filter(|path| !aiden_approvals::text::js_trim(path).is_empty()) else {
            return Err(ToolError::new("An image path is required."));
        };
        if signal.is_some_and(aiden_approvals::coordinator::AbortSignal::aborted) {
            return Err(ToolError { message: "Image sharing was cancelled.".to_owned(), aborted: true });
        }
        let home = verify_home(&options)?;
        let requested = home.join(supplied);
        let target = contained_target(&home, &requested)?;

        // The shared tool reads into this slot; the image leaves only after the second check.
        let read: Arc<Mutex<Option<SharedImage>>> = Arc::default();
        let slot = Arc::clone(&read);
        let reader = share_image_tool(ShareImageOptions::new(
            home.clone(),
            Arc::new(move |image, _| *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(image)),
        ));
        let path = target.as_deref().unwrap_or(&requested).to_string_lossy().into_owned();
        let result = reader.call(&ToolCall::new(call.id.clone(), aiden_json::json!({ "path": path })), signal)?;

        verify_home(&options)?;
        // A folder swapped for a link while the image was read would now resolve elsewhere.
        if target.is_none() || contained_target(&home, Path::new(&path))? != target {
            return Err(ToolError::new(OUTSIDE_FOLDER));
        }
        let image = read.lock().unwrap_or_else(PoisonError::into_inner).take();
        let image = image.ok_or_else(|| ToolError::new("The image could not be read."))?;
        (options.share)(image, &call.id).map_err(ToolError::new)?;
        Ok(result)
    });
    tool
}
