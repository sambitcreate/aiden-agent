//! port-of: main/services/display-image-artifact-store.test.ts

//! Durable payload staging for non-replayable display effects
//! (`main/services/display-image-artifact-store.ts`).
//!
//! A generated image is staged before the assistant message that carries it is committed, so a
//! crash between the two does not lose the paid image. Startup recovery turns leftover records into
//! an interrupted assistant message.
//!
//! `display-image-artifacts-v2.json` lists the images and `display-image-artifacts-blobs/` holds
//! their bytes by SHA-256. `display-image-artifacts.json` is the older list with the images inline;
//! see `artifact_index`. An unreadable or unsupported list is quarantined beside itself and a clean
//! one takes its place.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::StoreError;
use aiden_fs::sha256::sha256_hex;
use aiden_fs::store::RootResolver;
use aiden_fs::time::iso_string;
use aiden_json::{Object, Value};
use base64::Engine as _;

use crate::artifact_index::{ArtifactFiles, ArtifactRow, Payload, has_exact_keys, parse_hash, parse_head, utf16_len};
use crate::chat_artifacts::{
    ChatImageArtifact, ChatImageAttachment, MAX_ARTIFACT_NAME_CHARS, MAX_ATTACHMENTS_PER_MESSAGE,
    MAX_DISPLAY_IMAGE_BYTES_PER_CHAT, MAX_DISPLAY_IMAGE_PIXELS, MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT,
    MAX_DISPLAY_IMAGES_PER_CHAT, MAX_INLINE_IMAGE_BYTES, displayed_assistant_image_usage,
    is_canonical_raster_image_mime_type, parse_chat_image_artifact_v1, stored_attachment_ids,
    validate_display_image_dimensions,
};

pub use crate::artifact_index::bounded_identity;

/// `STORE_FILE`: the older list, with the images inline.
pub const DISPLAY_IMAGE_ARTIFACT_FILE: &str = "display-image-artifacts.json";
/// `MAX_STAGED_ARTIFACTS`.
pub const MAX_STAGED_ARTIFACTS: usize = 100;
const INVALID_PAYLOAD: &str = "Invalid display-image artifact staging payload.";
const IDENTITY_REUSED: &str = "Display-image artifact identity was reused.";

/// Errors from the staging store. Messages match the TS errors.
#[derive(Debug, thiserror::Error)]
pub enum DisplayImageStoreError {
    /// A refusal with the TS message.
    #[error("{0}")]
    Message(String),
    /// A durable-store failure.
    #[error(transparent)]
    Store(#[from] aiden_fs::StoreError),
}

fn message(text: impl Into<String>) -> DisplayImageStoreError {
    DisplayImageStoreError::Message(text.into())
}

/// One staged artifact (`StagedDisplayImageArtifact`).
#[derive(Debug, Clone, PartialEq)]
pub struct StagedDisplayImageArtifact {
    /// The chat that owns the artifact.
    pub chat_id: String,
    /// The generation that produced it.
    pub generation_id: String,
    /// The model that generated it.
    pub model: Option<String>,
    /// The stored image.
    pub artifact: ChatImageArtifact,
    /// Decoded pixels.
    pub pixels: u64,
    /// When staging happened.
    pub staged_at: f64,
}

/// Where a row's image is.
#[derive(Debug, Clone, PartialEq)]
enum ImageBody {
    /// In the row, as base64.
    Inline(Arc<str>),
    /// Its SHA-256, which names its file.
    Blob(String),
}

/// One listed image.
#[derive(Debug, Clone, PartialEq)]
struct ImageRow {
    chat_id: String,
    generation_id: String,
    model: Option<String>,
    id: String,
    name: String,
    mime_type: String,
    size: u64,
    body: ImageBody,
    pixels: u64,
    staged_at: f64,
}

/// The attachment of a row whose image is in the blob folder, without its data.
fn parse_listed_attachment(artifact: &Value) -> Option<ChatImageAttachment> {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let attachment = artifact.get("attachment")?;
    if !has_exact_keys(artifact, &["version", "kind", "attachment"], &[])
        || artifact.get("version").and_then(Value::as_f64) != Some(1.0)
        || text(artifact, "kind")? != "image"
        || !has_exact_keys(attachment, &["id", "name", "mimeType", "kind", "size"], &[])
        || text(attachment, "kind")? != "image"
    {
        return None;
    }
    let size = attachment.get("size").and_then(Value::as_f64)?;
    let (id, name, mime_type) = (text(attachment, "id")?, text(attachment, "name")?, text(attachment, "mimeType")?);
    let valid = bounded_identity(&id)
        && (1..=MAX_ARTIFACT_NAME_CHARS).contains(&utf16_len(&name))
        && is_canonical_raster_image_mime_type(&mime_type)
        && size.fract() == 0.0
        && (1.0..=MAX_INLINE_IMAGE_BYTES as f64).contains(&size);
    valid.then(|| ChatImageAttachment { id, name, mime_type, size: size as u64, data: String::new() })
}

fn has_pixels(bytes: &[u8], mime_type: &str, name: &str, pixels: u64) -> bool {
    validate_display_image_dimensions(bytes, mime_type, name).is_ok_and(|(width, height)| width * height == pixels)
}

impl ArtifactRow for ImageRow {
    fn parse(value: &Value, payload: Payload, version: f64) -> Option<Self> {
        let keys: &[&str] = match payload {
            Payload::Inline => &["artifact", "pixels"],
            Payload::Blob => &["artifact", "pixels", "dataHash"],
        };
        let head = parse_head(value, version, keys)?;
        let pixels = value
            .get("pixels")
            .and_then(Value::as_f64)
            .filter(|n| n.fract() == 0.0 && (1.0..=MAX_DISPLAY_IMAGE_PIXELS as f64).contains(n))?
            as u64;
        let artifact = value.get("artifact")?;
        let (attachment, body) = match payload {
            Payload::Inline => {
                let attachment = parse_chat_image_artifact_v1(artifact)?.attachment;
                let bytes = attachment.bytes()?;
                has_pixels(&bytes, &attachment.mime_type, &attachment.name, pixels).then_some(())?;
                let body = ImageBody::Inline(attachment.data.as_str().into());
                (attachment, body)
            }
            Payload::Blob => (parse_listed_attachment(artifact)?, ImageBody::Blob(parse_hash(value, "dataHash")?)),
        };
        Some(Self {
            chat_id: head.chat_id,
            generation_id: head.generation_id,
            model: head.model,
            id: attachment.id,
            name: attachment.name,
            mime_type: attachment.mime_type,
            size: attachment.size,
            body,
            pixels,
            staged_at: head.staged_at,
        })
    }

    fn to_value(&self) -> Value {
        let mut attachment = Object::new();
        attachment.insert("id", Value::from(self.id.as_str()));
        attachment.insert("name", Value::from(self.name.as_str()));
        attachment.insert("mimeType", Value::from(self.mime_type.as_str()));
        attachment.insert("kind", Value::from("image"));
        attachment.insert("size", Value::from(self.size as f64));
        let payload = match &self.body {
            ImageBody::Inline(data) => {
                attachment.insert("data", Value::from(data.as_ref()));
                Payload::Inline
            }
            ImageBody::Blob(_) => Payload::Blob,
        };
        let mut artifact = Object::new();
        artifact.insert("version", Value::from(1.0));
        artifact.insert("kind", Value::from("image"));
        artifact.insert("attachment", Value::Object(attachment));
        let mut object = Object::new();
        object.insert("version", Value::from(payload.version()));
        object.insert("chatId", Value::from(self.chat_id.as_str()));
        object.insert("generationId", Value::from(self.generation_id.as_str()));
        if let Some(model) = &self.model {
            object.insert("model", Value::from(model.as_str()));
        }
        object.insert("artifact", Value::Object(artifact));
        if let ImageBody::Blob(hash) = &self.body {
            object.insert("dataHash", Value::from(hash.as_str()));
        }
        object.insert("pixels", Value::from(self.pixels as f64));
        object.insert("stagedAt", Value::from(self.staged_at));
        Value::Object(object)
    }

    fn media_id(&self) -> &str {
        &self.id
    }

    fn blob(&self) -> Option<&str> {
        match &self.body {
            ImageBody::Inline(_) => None,
            ImageBody::Blob(hash) => Some(hash),
        }
    }

    fn fit(rows: &[Self]) -> bool {
        let usage = staged_usage(rows);
        rows.len() <= MAX_STAGED_ARTIFACTS && usage.is_within_limits()
    }

    fn merge(&mut self, other: &Self) -> bool {
        self.chat_id == other.chat_id && self.body == other.body && self.size == other.size
    }
}

impl ImageRow {
    /// Whether `other` is this image, staged at any time.
    fn is_same_image(&self, other: &Self) -> bool {
        *self == Self { staged_at: self.staged_at, ..other.clone() }
    }

    fn into_staged(self, data: String) -> StagedDisplayImageArtifact {
        let attachment =
            ChatImageAttachment { id: self.id, name: self.name, mime_type: self.mime_type, size: self.size, data };
        StagedDisplayImageArtifact {
            chat_id: self.chat_id,
            generation_id: self.generation_id,
            model: self.model,
            artifact: ChatImageArtifact { attachment },
            pixels: self.pixels,
            staged_at: self.staged_at,
        }
    }
}

fn staged_usage<'a>(rows: impl IntoIterator<Item = &'a ImageRow>) -> DisplayImageArtifactUsage {
    rows.into_iter().fold(DisplayImageArtifactUsage::default(), |usage, row| DisplayImageArtifactUsage {
        bytes: usage.bytes + row.size,
        count: usage.count + 1,
        pixels: usage.pixels + row.pixels,
    })
}

/// Pending usage for one chat (`DisplayImageArtifactUsage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DisplayImageArtifactUsage {
    /// Staged bytes.
    pub bytes: u64,
    /// Staged images.
    pub count: u64,
    /// Staged decoded pixels.
    pub pixels: u64,
}

impl DisplayImageArtifactUsage {
    fn is_within_limits(self) -> bool {
        self.bytes <= MAX_DISPLAY_IMAGE_BYTES_PER_CHAT && self.pixels <= MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT
    }
}

/// One chat offered to recovery (`DisplayImageArtifactRecoveryChat`).
#[derive(Debug, Clone)]
pub struct DisplayImageRecoveryChat {
    /// The chat id.
    pub id: String,
    /// The chat's stored messages.
    pub messages: Vec<Value>,
}

/// A recovered message (`RecoveredDisplayImageMessage`).
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredDisplayImageMessage {
    /// The chat to append to.
    pub chat_id: String,
    /// The image attachments.
    pub attachments: Vec<Value>,
    /// The earliest staged time in the message.
    pub created_at: f64,
    /// The model that generated them.
    pub model: Option<String>,
}

/// A display-image staging error is visible only when the store could not be replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayImageAvailability {
    /// Usable.
    Available,
    /// Quarantine failed: staging is blocked with this reason.
    Unavailable(String),
}

/// Staging options (`DisplayImageArtifactStoreOptions`).
pub struct DisplayImageStoreOptions {
    /// The directory holding the store file.
    pub root: RootResolver,
    /// The older list's file name (`display-image-artifacts.json`), which the other names follow.
    pub filename: String,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// Clock for quarantine names.
    pub clock: Arc<dyn Clock>,
    /// Ids for quarantine names.
    pub ids: Arc<dyn IdSource>,
}

impl DisplayImageStoreOptions {
    /// Options rooted at a fixed directory with the real clock.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            root: Arc::new(move || root.clone()),
            filename: DISPLAY_IMAGE_ARTIFACT_FILE.to_owned(),
            now: Arc::new(|| SystemClock::new().now_ms() as f64),
            clock: Arc::new(SystemClock::new()),
            ids: Arc::new(RandomIds),
        }
    }
}

struct Inner {
    files: ArtifactFiles<ImageRow>,
    initialized: bool,
    unavailable_reason: Option<String>,
    quarantined_path: Option<String>,
}

impl Inner {
    /// The row with its image, unless the file is missing or was changed.
    fn hydrate(&self, row: ImageRow) -> Option<StagedDisplayImageArtifact> {
        let data = match &row.body {
            ImageBody::Inline(data) => data.to_string(),
            ImageBody::Blob(hash) => {
                let bytes = self.files.payload(hash, MAX_INLINE_IMAGE_BYTES as u64)?;
                let intact =
                    bytes.len() as u64 == row.size && has_pixels(&bytes, &row.mime_type, &row.name, row.pixels);
                intact.then(|| base64::engine::general_purpose::STANDARD.encode(&bytes))?
            }
        };
        Some(row.into_staged(data))
    }

    /// Move an unusable list aside and open a clean one. The payloads its rows named are deleted by
    /// the next sweep.
    fn quarantine(&mut self, payload: Payload, preserved: &str) -> Result<(), DisplayImageStoreError> {
        fs::rename(self.files.path(payload)?, preserved).map_err(|error| message(error.to_string()))?;
        self.files.reopen(payload);
        let replacement = self.files.list(payload);
        replacement.load_shared()?;
        if replacement.loaded_from_corrupt_file()? || replacement.loaded_from_unsafe_file()? {
            return Err(message("The replacement display-image artifact store is unavailable."));
        }
        self.quarantined_path.get_or_insert_with(|| preserved.to_owned());
        Ok(())
    }
}

/// `DisplayImageArtifactStore`.
pub struct DisplayImageArtifactStore {
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    ids: Arc<dyn IdSource>,
    inner: Mutex<Inner>,
}

impl DisplayImageArtifactStore {
    /// `new DisplayImageArtifactStore(options)`.
    pub fn new(options: DisplayImageStoreOptions) -> Self {
        let files = ArtifactFiles::new(
            options.root,
            &options.filename,
            "bin",
            "Display-image artifact blob directory is invalid.",
        );
        Self {
            now: options.now,
            ids: options.ids,
            inner: Mutex::new(Inner { files, initialized: false, unavailable_reason: None, quarantined_path: None }),
        }
    }

    /// A store rooted at a fixed directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self::new(DisplayImageStoreOptions::at(root))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `initialize()`.
    pub fn initialize(&self) -> Result<(), DisplayImageStoreError> {
        let mut inner = self.inner();
        if inner.initialized {
            return Ok(());
        }
        // A failed move leaves the older list as it was, and the checks below quarantine it.
        inner.files.move_interim_rows().ok();
        for payload in [Payload::Inline, Payload::Blob] {
            let list = inner.files.list(payload);
            list.load_shared()?;
            let reason = if list.loaded_from_corrupt_file()? {
                "Display-image artifact staging is unreadable."
            } else if list.loaded_from_unsafe_file()? {
                "Display-image artifact staging has an unsupported shape."
            } else {
                continue;
            };
            let source = inner.files.path(payload)?.display().to_string();
            let stamp = iso_string((self.now)() as i64).replace([':', '.'], "-");
            let preserved = format!("{source}.invalid-{stamp}-{}", self.ids.uuid());
            if let Err(error) = inner.quarantine(payload, &preserved) {
                inner.unavailable_reason =
                    Some(format!("{reason} Aiden could not move {source} to {preserved}: {error}"));
            }
        }
        inner.initialized = true;
        Ok(())
    }

    fn initialized(&self) -> Result<MutexGuard<'_, Inner>, DisplayImageStoreError> {
        let inner = self.inner();
        if inner.initialized { Ok(inner) } else { Err(message("Display-image artifact staging is not initialized.")) }
    }

    fn available(&self) -> Result<MutexGuard<'_, Inner>, DisplayImageStoreError> {
        let inner = self.initialized()?;
        match &inner.unavailable_reason {
            Some(reason) => Err(message(reason.clone())),
            None => Ok(inner),
        }
    }

    /// `availability()`: whether staging and recovery may run.
    pub fn availability(&self) -> Result<DisplayImageAvailability, DisplayImageStoreError> {
        Ok(match &self.initialized()?.unavailable_reason {
            Some(reason) => DisplayImageAvailability::Unavailable(reason.clone()),
            None => DisplayImageAvailability::Available,
        })
    }

    /// `quarantinedPath()`.
    pub fn quarantined_path(&self) -> Result<Option<String>, DisplayImageStoreError> {
        Ok(self.initialized()?.quarantined_path.clone())
    }

    /// `stage(input)`: `"inserted"` or `"existing"` for the same artifact.
    pub fn stage(
        &self,
        chat_id: &str,
        generation_id: &str,
        model: Option<&str>,
        artifact: &ChatImageArtifact,
        pixels: u64,
    ) -> Result<&'static str, DisplayImageStoreError> {
        let mut inner = self.available()?;
        let attachment = &artifact.attachment;
        let bytes = attachment.bytes().ok_or_else(|| message(INVALID_PAYLOAD))?;
        let row = ImageRow {
            chat_id: chat_id.to_owned(),
            generation_id: generation_id.to_owned(),
            model: model.map(str::to_owned),
            id: attachment.id.clone(),
            name: attachment.name.clone(),
            mime_type: attachment.mime_type.clone(),
            size: attachment.size,
            body: ImageBody::Blob(sha256_hex(&bytes)),
            pixels,
            staged_at: (self.now)(),
        };
        let valid = parse_chat_image_artifact_v1(&artifact.to_value()).is_some()
            && has_pixels(&bytes, &row.mime_type, &row.name, pixels)
            && ImageRow::parse(&row.to_value(), Payload::Blob, Payload::Blob.version()).is_some();
        if !valid {
            return Err(message(INVALID_PAYLOAD));
        }

        if let Some(existing) = inner.files.older.load_shared()?.rows.iter().find(|listed| listed.id == row.id) {
            let inline = ImageRow { body: ImageBody::Inline(attachment.data.as_str().into()), ..row };
            return if existing.is_same_image(&inline) { Ok("existing") } else { Err(message(IDENTITY_REUSED)) };
        }
        let hash = sha256_hex(&bytes);
        let outcome = inner.files.publish(&[(&hash, &bytes)], |older, index| {
            if let Some(existing) = index.rows.iter().find(|listed| listed.id == row.id) {
                let same = existing.is_same_image(&row);
                return if same { Ok("existing") } else { Err(StoreError::other(IDENTITY_REUSED)) };
            }
            if older.len() + index.rows.len() >= MAX_STAGED_ARTIFACTS {
                return Err(StoreError::other("Display-image artifact staging is at capacity."));
            }
            if !staged_usage(older.iter().chain(&index.rows).chain([&row])).is_within_limits() {
                return Err(StoreError::other("Display-image artifact staging reached its process-wide limit."));
            }
            index.rows.push(row);
            index.revision += 1;
            Ok("inserted")
        })?;
        Ok(outcome)
    }

    /// `remove(chatId, artifactIds)`.
    pub fn remove(&self, chat_id: &str, artifact_ids: &[String]) -> Result<(), DisplayImageStoreError> {
        let inner = self.available()?;
        if !bounded_identity(chat_id) || artifact_ids.iter().any(|id| !bounded_identity(id)) {
            return Err(message("Invalid display-image artifact cleanup identity."));
        }
        let ids: HashSet<&str> = artifact_ids.iter().map(String::as_str).collect();
        Ok(inner.files.remove(|row| row.chat_id == chat_id && ids.contains(row.media_id()))?)
    }

    /// `deleteChat(chatId)`.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), DisplayImageStoreError> {
        Ok(self.available()?.files.remove(|row| row.chat_id == chat_id)?)
    }

    /// `pending()`: the staged artifacts whose image can be read.
    pub fn pending(&self) -> Result<Vec<StagedDisplayImageArtifact>, DisplayImageStoreError> {
        let inner = self.available()?;
        Ok(inner.files.rows()?.into_iter().filter_map(|row| inner.hydrate(row)).collect())
    }

    /// `pendingChatIds()`.
    pub fn pending_chat_ids(&self) -> Result<Vec<String>, DisplayImageStoreError> {
        let mut ids = Vec::new();
        for row in self.available()?.files.rows()? {
            if !ids.contains(&row.chat_id) {
                ids.push(row.chat_id);
            }
        }
        Ok(ids)
    }

    /// `usageByChat(chatId)`.
    pub fn usage_by_chat(&self, chat_id: &str) -> Result<DisplayImageArtifactUsage, DisplayImageStoreError> {
        let inner = self.available()?;
        if !bounded_identity(chat_id) {
            return Err(message("Invalid display-image artifact chat identity."));
        }
        Ok(staged_usage(inner.files.rows()?.iter().filter(|row| row.chat_id == chat_id)))
    }

    /// `hasPending(chatId)`.
    pub fn has_pending(&self, chat_id: &str) -> Result<bool, DisplayImageStoreError> {
        let unavailable = self.initialized()?.unavailable_reason.is_some();
        if !bounded_identity(chat_id) {
            return Err(message("Invalid display-image artifact chat identity."));
        }
        Ok(unavailable || self.usage_by_chat(chat_id)?.count > 0)
    }

    /// `recover(chats, append)`: append an interrupted assistant message per generation. A chat that
    /// fails keeps its images, and the first error is returned once the others were recovered.
    pub fn recover(
        &self,
        chats: &[DisplayImageRecoveryChat],
        append: &mut dyn FnMut(RecoveredDisplayImageMessage) -> Result<(), DisplayImageStoreError>,
    ) -> Result<(), DisplayImageStoreError> {
        let mut by_chat: indexmap::IndexMap<String, Vec<ImageRow>> = indexmap::IndexMap::new();
        for row in self.available()?.files.rows()? {
            by_chat.entry(row.chat_id.clone()).or_default().push(row);
        }
        let mut first_error = None;
        for (chat_id, rows) in by_chat {
            // A chat that is missing here may be unreadable, not deleted: keep the only copy.
            let Some(chat) = chats.iter().find(|chat| chat.id == chat_id) else { continue };
            if let Err(error) = self.recover_chat(chat, &rows, append) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn recover_chat(
        &self,
        chat: &DisplayImageRecoveryChat,
        rows: &[ImageRow],
        append: &mut dyn FnMut(RecoveredDisplayImageMessage) -> Result<(), DisplayImageStoreError>,
    ) -> Result<(), DisplayImageStoreError> {
        let chat_id = &chat.id;
        let persisted = stored_attachment_ids(&chat.messages);
        let unpersisted: Vec<&ImageRow> = rows.iter().filter(|row| !persisted.contains(&row.id)).collect();
        let (bytes, count, pixels) = displayed_assistant_image_usage(&chat.messages);
        let staged = staged_usage(unpersisted.iter().copied());
        let total = DisplayImageArtifactUsage {
            bytes: bytes + staged.bytes,
            count: count + staged.count,
            pixels: pixels + staged.pixels,
        };
        if !total.is_within_limits() || total.count > MAX_DISPLAY_IMAGES_PER_CHAT {
            return Err(message(format!("Recovered image artifacts would exceed chat {chat_id}'s limits.")));
        }
        let mut generations: indexmap::IndexMap<&str, Vec<StagedDisplayImageArtifact>> = indexmap::IndexMap::new();
        for row in unpersisted {
            let image = self.available()?.hydrate(row.clone()).ok_or_else(|| {
                message(format!("Recovered image artifact {} for chat {chat_id} is missing or unreadable.", row.id))
            })?;
            generations.entry(&row.generation_id).or_default().push(image);
        }
        let staged_at =
            |images: &[StagedDisplayImageArtifact]| images.iter().map(|i| i.staged_at).fold(f64::INFINITY, f64::min);
        let mut generations: Vec<Vec<StagedDisplayImageArtifact>> = generations.into_values().collect();
        generations.sort_by(|left, right| staged_at(left).total_cmp(&staged_at(right)));
        for generation in generations {
            for chunk in generation.chunks(MAX_ATTACHMENTS_PER_MESSAGE) {
                append(RecoveredDisplayImageMessage {
                    chat_id: chat_id.clone(),
                    attachments: chunk.iter().map(|image| image.artifact.attachment.to_value()).collect(),
                    created_at: staged_at(&generation),
                    model: chunk[0].model.clone(),
                })?;
            }
        }
        self.remove(chat_id, &rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>())
    }

    /// The older list's path.
    pub fn path(&self) -> Result<PathBuf, DisplayImageStoreError> {
        Ok(self.inner().files.path(Payload::Inline)?)
    }
}
