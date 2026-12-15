//! Read-only Files IPC handlers for a Bot's own folder (`bots:files:*`).
//! Port of `main/handlers/bot-files.ts`.
//!
//! Paths are resolved below the Bot's folder by the shared workspace file readers (no traversal,
//! no symlink escape, no `.git`). Nothing here writes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use aiden_bots::types::{BOT_ID_CHARS, is_path_safe_bot_capability_id};
use aiden_core::utf16_len;
use aiden_fs::read::read_regular_file;
use aiden_json::{Object, Value, json};
use aiden_remote_host::workspace_files::{
    WorkspaceFileDocument, WorkspaceFileIndex, list_workspace_files, read_workspace_file, resolve_existing_path,
};
use aiden_shared::bots::util::js_trim;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channels for Bot files.
pub const BOT_FILES_LIST_CHANNEL: &str = "bots:files:list";
pub const BOT_FILES_READ_CHANNEL: &str = "bots:files:read";
pub const BOT_FILES_READ_IMAGE_CHANNEL: &str = "bots:files:readImage";
pub const BOT_FILES_REVEAL_CHANNEL: &str = "bots:files:reveal";

const MAX_PATH_CHARS: usize = 4_096;
/// `MAX_INLINE_IMAGE_BYTES` (`renderer/shared/attachment-contract.ts`).
const MAX_INLINE_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

/// Bounded raster image preview returned by `bots:files:readImage` (`WorkspaceImageDocument`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotImageDocument {
    pub path: String,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub size: usize,
    pub modified_at: f64,
}

/// Host port for `register_bot_file_handlers`.
#[async_trait]
pub trait BotFileHandlerPort: Send + Sync {
    /// The Bot's folder. Fails for a Bot that does not exist.
    async fn home_path(&self, bot_id: &str) -> IpcResult<PathBuf>;
    /// Show one already-confined regular file in the OS file manager. Never executes it.
    async fn reveal(&self, file: &Path) -> IpcResult<()>;
}

fn bot_id_of(value: &Value) -> IpcResult<String> {
    value
        .as_str()
        .filter(|id| is_path_safe_bot_capability_id(id, BOT_ID_CHARS))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot id.".to_owned())
}

fn path_of(value: &Value) -> IpcResult<String> {
    let Some(s) = value.as_str() else {
        return Err("Invalid file path.".to_owned());
    };
    if js_trim(s).is_empty() || utf16_len(s) > MAX_PATH_CHARS || s.contains('\0') {
        return Err("Invalid file path.".to_owned());
    }
    Ok(s.to_owned())
}

/// Detect supported raster image MIME type by magic bytes (PNG/JPEG/GIF/WebP/BMP).
pub fn sniff_raster_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return Some("image/bmp");
    }
    None
}

/// `readWorkspaceImage`: one bounded raster image below `root`.
pub fn read_bot_folder_image(root: &Path, supplied_path: &str) -> IpcResult<BotImageDocument> {
    let resolved = resolve_existing_path(root, supplied_path).map_err(|e| e.to_string())?;
    let path = resolved.relative_path;
    let unreadable = |e: std::io::Error| format!("{path} cannot be read: {e}");
    let metadata = fs::metadata(&resolved.full_path).map_err(unreadable)?;
    if !metadata.is_file() {
        return Err(format!("{path} is not a file."));
    }
    if metadata.len() == 0 {
        return Err(format!("{path} is empty and cannot be previewed."));
    }
    if metadata.len() > MAX_INLINE_IMAGE_BYTES {
        return Err(format!("{path} is too large to preview in Aiden ({} MB).", metadata.len().div_ceil(1_000_000)));
    }
    let data = read_regular_file(&resolved.full_path, Some(MAX_INLINE_IMAGE_BYTES), None)
        .map_err(|e| format!("{path} cannot be read: {e}"))?;
    let Some(mime_type) = sniff_raster_image_mime(&data) else {
        return Err(format!("{path} is not a supported image."));
    };
    let modified_at = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |since| since.as_secs_f64() * 1_000.0);
    Ok(BotImageDocument { mime_type: mime_type.to_owned(), size: data.len(), data, modified_at, path })
}

/// `resolveWorkspaceFileForReveal`: the real path of one regular file below `root`.
pub fn resolve_bot_folder_file_for_reveal(root: &Path, supplied_path: &str) -> IpcResult<PathBuf> {
    let resolved = resolve_existing_path(root, supplied_path).map_err(|e| e.to_string())?;
    let metadata =
        fs::metadata(&resolved.full_path).map_err(|e| format!("{} cannot be read: {e}", resolved.relative_path))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a file.", resolved.relative_path));
    }
    Ok(resolved.full_path)
}

fn index_to_value(index: &WorkspaceFileIndex) -> Value {
    let entries: Vec<Value> = index
        .entries
        .iter()
        .map(|entry| {
            let mut row = Object::new();
            row.insert("path".to_owned(), json!(entry.path));
            row.insert("name".to_owned(), json!(entry.name));
            row.insert("parentPath".to_owned(), json!(entry.parent_path));
            row.insert("depth".to_owned(), json!(entry.depth));
            row.insert("kind".to_owned(), json!(entry.kind.as_str()));
            row.insert("symbolic".to_owned(), json!(entry.symbolic));
            if let Some(size) = entry.size {
                row.insert("size".to_owned(), json!(size));
            }
            if let Some(modified_at) = entry.modified_at {
                row.insert("modifiedAt".to_owned(), json!(modified_at));
            }
            Value::Object(row)
        })
        .collect();
    json!({
        "entries": entries,
        "truncated": index.truncated,
        "skippedDirectories": index.skipped_directories,
    })
}

fn document_to_value(document: &WorkspaceFileDocument) -> Value {
    let mut value = Object::new();
    value.insert("path".to_owned(), json!(document.path));
    value.insert("content".to_owned(), json!(document.content));
    value.insert("size".to_owned(), json!(document.size));
    value.insert("modifiedAt".to_owned(), json!(document.modified_at));
    value.insert("version".to_owned(), json!(document.version));
    if let Some(warning) = &document.warning {
        value.insert("warning".to_owned(), json!(warning));
    }
    Value::Object(value)
}

/// Run one bounded disk read off the async threads.
async fn read_disk<T: Send + 'static>(read: impl FnOnce() -> IpcResult<T> + Send + 'static) -> IpcResult<T> {
    tokio::task::spawn_blocking(read).await.map_err(|e| e.to_string())?
}

fn extract_bot_and_path(input: &Value) -> IpcResult<(String, String)> {
    match input {
        Value::Array(items) if items.len() == 2 => Ok((bot_id_of(&items[0])?, path_of(&items[1])?)),
        Value::Object(obj) => Ok((
            bot_id_of(obj.get("botId").unwrap_or(&Value::Null))?,
            path_of(obj.get("path").unwrap_or(&Value::Null))?,
        )),
        _ => Err("Invalid file path.".to_owned()),
    }
}

/// Register `bots:files:list`, `bots:files:read`, `bots:files:readImage`, and `bots:files:reveal`.
pub fn register_bot_file_handlers<R: HandlerRegistrar>(registrar: &mut R, port: Arc<dyn BotFileHandlerPort>) {
    let list_port = port.clone();
    registrar.register(
        BOT_FILES_LIST_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = list_port.clone();
            Box::pin(async move {
                let id = bot_id_of(&input)?;
                let root = port.home_path(&id).await?;
                read_disk(move || list_workspace_files(&root).map(|i| index_to_value(&i)).map_err(|e| e.to_string()))
                    .await
            })
        }),
    );

    let read_port = port.clone();
    registrar.register(
        BOT_FILES_READ_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = read_port.clone();
            Box::pin(async move {
                let (id, relative) = extract_bot_and_path(&input)?;
                let root = port.home_path(&id).await?;
                read_disk(move || {
                    read_workspace_file(&root, &relative, None, None)
                        .map(|document| document_to_value(&document))
                        .map_err(|e| e.to_string())
                })
                .await
            })
        }),
    );

    let img_port = port.clone();
    registrar.register(
        BOT_FILES_READ_IMAGE_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = img_port.clone();
            Box::pin(async move {
                let (id, relative) = extract_bot_and_path(&input)?;
                let root = port.home_path(&id).await?;
                let img = read_disk(move || read_bot_folder_image(&root, &relative)).await?;
                aiden_json::to_value(&img).map_err(|e| e.to_string())
            })
        }),
    );

    registrar.register(
        BOT_FILES_REVEAL_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = port.clone();
            Box::pin(async move {
                let (id, relative) = extract_bot_and_path(&input)?;
                let root = port.home_path(&id).await?;
                port.reveal(&read_disk(move || resolve_bot_folder_file_for_reveal(&root, &relative)).await?).await?;
                Ok(json!(null))
            })
        }),
    );
}
