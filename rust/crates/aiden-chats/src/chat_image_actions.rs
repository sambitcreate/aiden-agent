//! port-of: main/services/chat-image-actions.test.ts

//! Actions on an image shown in a chat (`main/services/chat-image-actions.ts`): save it to
//! Downloads, copy it to the clipboard, and reveal a saved copy in the file manager. The caller
//! names the image only by chat and attachment id; the bytes always come from the stored chat.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use base64::Engine as _;

use crate::chat_artifacts::is_canonical_raster_image_mime_type;

const MAX_ID_LENGTH: usize = 256;
const MAX_FILE_STEM: usize = 120;
/// `MAX_FILE_STEM_BYTES`: most UTF-8 bytes a file name stem may take.
pub const MAX_FILE_STEM_BYTES: usize = 180;
const MAX_UNIQUE_ATTEMPTS: usize = 1_000;

fn extension_for(mime_type: &str) -> Option<&'static str> {
    match mime_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        "image/heic" => Some("heic"),
        "image/heif" => Some("heif"),
        _ => None,
    }
}

/// `getChat(chatId)`.
pub type GetChat = Arc<dyn Fn(&str) -> Result<Option<Value>, String> + Send + Sync>;
/// `readImage(sha256, size)`.
pub type ReadImage = Arc<dyn Fn(&str, u64) -> Result<Option<Vec<u8>>, String> + Send + Sync>;
/// `downloadsDir()`.
pub type DownloadsDir = Arc<dyn Fn() -> PathBuf + Send + Sync>;
/// `writeClipboardImage(bytes)`.
pub type WriteClipboardImage = Arc<dyn Fn(&[u8]) -> Result<(), String> + Send + Sync>;
/// `showItemInFolder(path)`.
pub type ShowItemInFolder = Arc<dyn Fn(&str) + Send + Sync>;

/// What the actions need from the app (`ChatImageActionDeps`).
pub struct ChatImageActionDeps {
    /// The chat as stored (`getChat`).
    pub get_chat: GetChat,
    /// One stored image's bytes by hash, when the chat keeps images as files (`readImage`).
    pub read_image: Option<ReadImage>,
    /// The folder to save into (`downloadsDir`).
    pub downloads_dir: DownloadsDir,
    /// Write the bytes as an image to the clipboard (`writeClipboardImage`).
    pub write_clipboard_image: WriteClipboardImage,
    /// Reveal a file in the file manager (`showItemInFolder`).
    pub show_item_in_folder: ShowItemInFolder,
}

struct ImageRef {
    chat_id: String,
    attachment_id: String,
}

fn parse_image_ref(input: &Value) -> Result<ImageRef, String> {
    let Some(object) = input.as_object() else { return Err("Invalid image request.".to_owned()) };
    let valid = |field: Option<&Value>| {
        field.and_then(Value::as_str).is_some_and(|value| !value.is_empty() && value.chars().count() <= MAX_ID_LENGTH)
    };
    if object.keys().any(|key| key != "chatId" && key != "attachmentId")
        || !valid(object.get("chatId"))
        || !valid(object.get("attachmentId"))
    {
        return Err("Invalid image request.".to_owned());
    }
    Ok(ImageRef {
        chat_id: object.get("chatId").and_then(Value::as_str).unwrap_or_default().to_owned(),
        attachment_id: object.get("attachmentId").and_then(Value::as_str).unwrap_or_default().to_owned(),
    })
}

fn is_grapheme_extender(ch: char) -> bool {
    matches!(ch,
        '\u{0300}'..='\u{036f}'
        | '\u{0483}'..='\u{0489}'
        | '\u{0591}'..='\u{05bd}'
        | '\u{0610}'..='\u{061a}'
        | '\u{064b}'..='\u{065f}'
        | '\u{0670}'
        | '\u{06d6}'..='\u{06dc}'
        | '\u{0900}'..='\u{0903}'
        | '\u{093a}'..='\u{094f}'
        | '\u{0e31}'..='\u{0e3a}'
        | '\u{1ab0}'..='\u{1aff}'
        | '\u{1dc0}'..='\u{1dff}'
        | '\u{200c}'..='\u{200d}'
        | '\u{20d0}'..='\u{20ff}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{fe20}'..='\u{fe2f}'
        | '\u{1f3fb}'..='\u{1f3ff}'
        | '\u{e0020}'..='\u{e007f}')
}

/// A coarse grapheme segmentation: a base character plus its extenders, and ZWJ sequences.
pub fn grapheme_slices(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut join_next = false;
    for (index, ch) in text.char_indices() {
        if index == start {
            continue;
        }
        let extends = join_next || is_grapheme_extender(ch);
        join_next = ch == '\u{200d}';
        if !extends {
            out.push(&text[start..index]);
            start = index;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn is_disallowed_file_char(ch: char) -> bool {
    matches!(ch,
        '\u{0000}'..='\u{001f}'
        | '\u{007f}'..='\u{009f}'
        | '\u{061c}'
        | '\u{200e}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}'
        | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

/// The longest prefix of `text` within `max_units` UTF-16 units and `max_bytes` UTF-8 bytes, cut
/// only between graphemes.
pub fn truncate_file_name_text(text: &str, max_units: usize, max_bytes: usize) -> String {
    if text.encode_utf16().count() <= max_units && text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut units = 0usize;
    let mut bytes = 0usize;
    let mut kept = String::new();
    for segment in grapheme_slices(text) {
        units += segment.encode_utf16().count();
        bytes += segment.len();
        if units > max_units || bytes > max_bytes {
            break;
        }
        kept.push_str(segment);
    }
    kept
}

/// `safeFileNameStem`: no separators, controls, bidi overrides or leading dots.
pub fn safe_file_name_stem(name: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    let mut last_was_space = false;
    for ch in name.chars() {
        if is_disallowed_file_char(ch) || js_whitespace(ch) {
            if !last_was_space {
                cleaned.push(' ');
            }
            last_was_space = true;
        } else {
            cleaned.push(ch);
            last_was_space = false;
        }
    }
    let cleaned = cleaned.trim();
    let cleaned = cleaned.trim_start_matches(['.', ' ']);
    let truncated = truncate_file_name_text(cleaned, MAX_FILE_STEM, MAX_FILE_STEM_BYTES);
    let trimmed = truncated.trim();
    if trimmed.is_empty() { fallback.to_owned() } else { trimmed.to_owned() }
}

/// `safeImageFileStem`: strip a trailing extension, then make the stem safe.
pub fn safe_image_file_stem(name: &str) -> String {
    stem_of(name, "Image")
}

fn stem_of(name: &str, fallback: &str) -> String {
    let bytes = name.as_bytes();
    let mut cut = name.len();
    if let Some(dot) = name.rfind('.') {
        let extension = &bytes[dot + 1..];
        if (1..=5).contains(&extension.len()) && extension.iter().all(u8::is_ascii_alphanumeric) {
            cut = dot;
        }
    }
    safe_file_name_stem(&name[..cut], fallback)
}

struct FoundImage {
    attachment: Value,
    mime_type: String,
    bytes: Vec<u8>,
}

/// `createChatImageActions(deps)`.
pub struct ChatImageActions {
    deps: ChatImageActionDeps,
    saved: Mutex<HashSet<String>>,
}

impl ChatImageActions {
    /// The actions for one app session.
    pub fn new(deps: ChatImageActionDeps) -> Self {
        Self { deps, saved: Mutex::new(HashSet::new()) }
    }

    fn image(&self, input: &Value) -> Result<FoundImage, String> {
        let reference = parse_image_ref(input)?;
        let Some(chat) = (self.deps.get_chat)(&reference.chat_id)? else {
            return Err("The chat is no longer available.".to_owned());
        };
        let missing = || "This image isn't saved in the chat yet. Try again when the response finishes.".to_owned();
        let Some(messages) = chat.get("messages").and_then(Value::as_array) else { return Err(missing()) };
        for message in messages {
            let Some(attachments) = message.get("attachments").and_then(Value::as_array) else { continue };
            let Some(attachment) = attachments.iter().find(|candidate| {
                candidate.get("id").and_then(Value::as_str) == Some(reference.attachment_id.as_str())
            }) else {
                continue;
            };
            let Some(mime_type) = attachment.get("mimeType").and_then(Value::as_str) else { break };
            if attachment.get("kind").and_then(Value::as_str) != Some("image")
                || !is_canonical_raster_image_mime_type(mime_type)
            {
                break;
            }
            let bytes = match attachment.get("data").and_then(Value::as_str) {
                Some(data) => base64::engine::general_purpose::STANDARD.decode(data).ok(),
                None => match (attachment.get("sha256").and_then(Value::as_str), &self.deps.read_image) {
                    (Some(sha256), Some(read)) => {
                        let size = attachment.get("size").and_then(Value::as_f64).unwrap_or(0.0);
                        read(sha256, size.max(0.0) as u64)?
                    }
                    _ => None,
                },
            };
            let Some(bytes) = bytes else { break };
            return Ok(FoundImage { attachment: attachment.clone(), mime_type: mime_type.to_owned(), bytes });
        }
        Err(missing())
    }

    /// `saveToDownloads(input)`: a new file in Downloads, never overwriting.
    pub fn save_to_downloads(&self, input: &Value) -> Result<PathBuf, String> {
        const FAILED: &str = "Aiden couldn't save the image to Downloads.";
        let image = self.image(input)?;
        let stem = safe_image_file_stem(image.attachment.get("name").and_then(Value::as_str).unwrap_or("Image"));
        let extension = extension_for(&image.mime_type).ok_or_else(|| FAILED.to_owned())?;
        self.save_new(&stem, extension, &image.bytes, FAILED)
    }

    /// Saves a PDF that the full view shows, the way an image is saved (`rust-only`: main's viewer has
    /// a download button of its own).
    pub fn save_pdf_to_downloads(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        self.save_new(&stem_of(name, "Document"), "pdf", bytes, "Aiden couldn't save the PDF to Downloads.")
    }

    fn save_new(&self, stem: &str, extension: &str, bytes: &[u8], failed: &str) -> Result<PathBuf, String> {
        let directory = (self.deps.downloads_dir)();
        std::fs::create_dir_all(&directory).map_err(|_| failed.to_owned())?;
        for attempt in 0..MAX_UNIQUE_ATTEMPTS {
            let file_name =
                if attempt == 0 { format!("{stem}.{extension}") } else { format!("{stem} ({attempt}).{extension}") };
            let path = directory.join(file_name);
            let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o644).open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(failed.to_owned()),
            };
            if file.write_all(bytes).is_err() {
                drop(file);
                std::fs::remove_file(&path).ok();
                return Err(failed.to_owned());
            }
            drop(file);
            self.saved.lock().unwrap_or_else(PoisonError::into_inner).insert(path.display().to_string());
            return Ok(path);
        }
        Err("Aiden couldn't find a free file name in Downloads.".to_owned())
    }

    /// `copy(input)`.
    pub fn copy(&self, input: &Value) -> Result<bool, String> {
        let image = self.image(input)?;
        (self.deps.write_clipboard_image)(&image.bytes).map_err(|_| "Aiden couldn't copy this image.".to_owned())?;
        Ok(true)
    }

    /// `data(input)`: the image's base64 bytes, for reusing it in a new message.
    pub fn data(&self, input: &Value) -> Result<String, String> {
        let image = self.image(input)?;
        Ok(base64::engine::general_purpose::STANDARD.encode(&image.bytes))
    }

    /// `showSaved(filePath)`: reveals only a file this app session saved.
    pub fn show_saved(&self, file_path: &Value) -> Result<bool, String> {
        let Some(path) = file_path.as_str() else { return Err("That saved image isn't available.".to_owned()) };
        if !self.saved.lock().unwrap_or_else(PoisonError::into_inner).contains(path) {
            return Err("That saved image isn't available.".to_owned());
        }
        (self.deps.show_item_in_folder)(path);
        Ok(true)
    }
}
