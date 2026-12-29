//! Ports main/services/share-image-tool.ts: the `share_image` outbound-sharing tool.
//!
//! The model may attach a verified, complete PNG or JPEG from this computer to its response.
//! This is never an inspection tool: it cannot add an image to model input. A cancelled call
//! shares nothing, and the result text never repeats the absolute path.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::{Value, json};

use crate::foreground::{ForegroundRun, ReadScope};
use crate::seam::{ReplayPolicy, ToolCall, ToolError, ToolResult, ToolSpec};

/// `SHARE_IMAGE_TOOL_NAME`.
pub const SHARE_IMAGE_TOOL_NAME: &str = "share_image";
/// `MAX_IMAGE_BYTES` (`attachments.ts`).
pub const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
/// `createShareImageTool`'s description, verbatim.
pub const SHARE_IMAGE_DESCRIPTION: &str = "Attach a PNG or JPEG file from this computer to your response so the user can receive it in Aiden Agent and on paired iPhone, iPad and Android devices. This is an outbound sharing tool: it cannot inspect an image or add one to model input. Never call it to view, understand, or analyze an image. Images attached by the user are already supplied in the conversation when the selected model supports vision. Use this tool only when the user asks to see or receive a local image file. Relative paths start at the active workspace; absolute paths are accepted after user approval.";

const PNG_TRAILER: [u8; 12] = [0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];

/// One image the tool shares (`Attachment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedImage {
    /// `shared_<id>`.
    pub id: String,
    /// A safe display name.
    pub name: String,
    /// `image/png` or `image/jpeg`.
    pub mime_type: &'static str,
    /// `image`.
    pub kind: &'static str,
    /// Byte length.
    pub size: usize,
    /// Base64 of the bytes.
    pub data: String,
}

/// Places the image at the call's row (`share(attachment, toolCallId)`); an error fails the call.
pub type ShareImageFn = Arc<dyn Fn(SharedImage, &str) -> Result<(), String> + Send + Sync>;

/// Turns the asked path into the picture's path, or refuses it.
pub type LocateImageFn = Arc<dyn Fn(&str) -> Result<PathBuf, ToolError> + Send + Sync>;
/// Refuses a picture that is no longer where it was allowed.
pub type RecheckImageFn = Arc<dyn Fn(&Path) -> Result<(), ToolError> + Send + Sync>;

/// `scopeToWorkspace`: the caller's own rules for where an image may come from. Both checks touch
/// the disk, so they run inside the limited read.
#[derive(Clone)]
pub struct ImageBoundary {
    /// Turns the supplied path into the one to read, or refuses it.
    pub locate: LocateImageFn,
    /// Checks the path that was read once more, before the image goes anywhere.
    pub recheck: RecheckImageFn,
}

/// What the host provides.
#[derive(Clone)]
pub struct ShareImageOptions {
    /// The workspace folder relative paths start at.
    pub workspace_root: PathBuf,
    /// Where the image goes.
    pub share: ShareImageFn,
    /// Rules beyond "a complete PNG or JPEG"; `None` accepts any path.
    pub boundary: Option<ImageBoundary>,
    /// Whose reads these are.
    pub reads: ReadScope,
}

impl ShareImageOptions {
    /// Options for one workspace and sink.
    pub fn new(workspace_root: impl Into<PathBuf>, share: ShareImageFn) -> Self {
        Self { workspace_root: workspace_root.into(), share, boundary: None, reads: ReadScope::default() }
    }
}

const CANCELLED: &str = "Image sharing was cancelled.";

/// `imageBytesMatchMime`: the leading signature for PNG or JPEG.
fn image_bytes_match_mime(bytes: &[u8], mime_type: &str) -> bool {
    if mime_type == "image/png" {
        bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
    } else if mime_type == "image/jpeg" {
        bytes.starts_with(&[0xff, 0xd8, 0xff])
    } else {
        false
    }
}

fn complete_image(bytes: &[u8], mime_type: &str) -> bool {
    if mime_type == "image/jpeg" {
        return bytes.len() >= 2 && bytes[bytes.len() - 2] == 0xff && bytes[bytes.len() - 1] == 0xd9;
    }
    bytes.len() >= PNG_TRAILER.len() && bytes[bytes.len() - PNG_TRAILER.len()..] == PNG_TRAILER
}

fn detected_mime_type(bytes: &[u8]) -> Option<&'static str> {
    for mime in ["image/png", "image/jpeg"] {
        if image_bytes_match_mime(bytes, mime) && complete_image(bytes, mime) {
            return Some(if mime == "image/png" { "image/png" } else { "image/jpeg" });
        }
    }
    None
}

/// `safeDisplayName`: no control characters, trimmed, at most 255 characters.
fn safe_display_name(file_path: &Path, mime_type: &str) -> String {
    let fallback = if mime_type == "image/png" { "Image.png" } else { "Image.jpg" };
    let leaf: String = file_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .filter(|c| (*c as u32) > 0x1f && *c != '\u{7f}')
        .collect();
    let leaf = aiden_approvals::text::js_trim(&leaf);
    let chosen = if leaf.is_empty() { fallback } else { leaf };
    chosen.chars().take(255).collect()
}

struct VerifiedImage {
    bytes: Vec<u8>,
    mime_type: &'static str,
    resolved_path: PathBuf,
}

/// `readVerifiedImage`: one stable, complete image file, read through a non-following descriptor.
fn read_verified_image(file_path: &Path, run: &ForegroundRun) -> Result<VerifiedImage, ToolError> {
    run.check(CANCELLED)?;
    let resolved_path =
        fs::canonicalize(file_path).map_err(|_| ToolError::new("Choose a PNG or JPEG image no larger than 8 MB."))?;
    let before = fs::symlink_metadata(&resolved_path)
        .map_err(|_| ToolError::new("Choose a PNG or JPEG image no larger than 8 MB."))?;
    if !before.is_file() || before.size() < 1 || before.size() > MAX_IMAGE_BYTES {
        return Err(ToolError::new("Choose a PNG or JPEG image no larger than 8 MB."));
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&resolved_path)
        .map_err(|_| ToolError::new("The image changed before Aiden could share it."))?;
    let opened = file.metadata().map_err(|_| ToolError::new("The image changed before Aiden could share it."))?;
    if !opened.is_file() || opened.dev() != before.dev() || opened.ino() != before.ino() {
        return Err(ToolError::new("The image changed before Aiden could share it."));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|_| ToolError::new("The image could not be read."))?;
    run.check(CANCELLED)?;
    let after = fs::symlink_metadata(&resolved_path)
        .map_err(|_| ToolError::new("The image changed while Aiden was reading it."))?;
    if after.dev() != opened.dev()
        || after.ino() != opened.ino()
        || after.len() != bytes.len() as u64
        || after.mtime() != opened.mtime()
        || after.mtime_nsec() != opened.mtime_nsec()
    {
        return Err(ToolError::new("The image changed while Aiden was reading it."));
    }
    let Some(mime_type) = detected_mime_type(&bytes) else {
        return Err(ToolError::new("Only complete PNG and JPEG images can be shared in chat."));
    };
    Ok(VerifiedImage { bytes, mime_type, resolved_path })
}

/// A per-share unique id: `shared_<random UUID v4>`, like TS `randomUUID()`. It carries nothing
/// about the image's bytes, path or this process, so a synced id discloses nothing.
fn share_id() -> String {
    use aiden_core::IdSource as _;
    format!("shared_{}", aiden_core::RandomIds.uuid())
}

fn execute(
    options: &ShareImageOptions,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, ToolError> {
    let supplied = call.arguments.as_object().and_then(|o| o.get("path")).and_then(Value::as_str);
    let Some(supplied) = supplied.filter(|path| !aiden_approvals::text::js_trim(path).is_empty()) else {
        return Err(ToolError::new("An image path is required."));
    };
    let image = {
        let (options, supplied) = (options.clone(), supplied.to_owned());
        options.reads.clone().read("image", signal, move |run| {
            let requested = match &options.boundary {
                Some(boundary) => (boundary.locate)(&supplied)?,
                None => options.workspace_root.join(&supplied),
            };
            let image = read_verified_image(&requested, run)?;
            if let Some(boundary) = &options.boundary {
                (boundary.recheck)(&requested)?;
            }
            Ok(image)
        })
    };
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(ToolError { message: CANCELLED.to_owned(), aborted: true });
    }
    let image = image?;
    let name = safe_display_name(&image.resolved_path, image.mime_type);
    let attachment = SharedImage {
        id: share_id(),
        name: name.clone(),
        mime_type: image.mime_type,
        kind: "image",
        size: image.bytes.len(),
        data: base64_encode(&image.bytes),
    };
    let size = attachment.size;
    (options.share)(attachment, &call.id).map_err(ToolError::new)?;
    Ok(ToolResult::text(aiden_json::to_string(&json!({"shared": true, "name": name, "size": size}))))
}

fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// `createShareImageTool`: the outbound sharing tool.
pub fn share_image_tool(options: ShareImageOptions) -> ToolSpec {
    let execute: crate::seam::Execute = {
        let options = options.clone();
        Arc::new(move |call, signal| execute(&options, call, signal))
    };
    let mut tool = ToolSpec::new(SHARE_IMAGE_TOOL_NAME, execute);
    tool.label = "Share Image".to_owned();
    tool.description = SHARE_IMAGE_DESCRIPTION.to_owned();
    tool.parameters = json!({
        "type": "object",
        "required": ["path"],
        "properties": {"path": {"type": "string", "description": "Workspace-relative or absolute path to the PNG or JPEG."}},
    });
    tool.replay = Some(ReplayPolicy::Never);
    tool
}
