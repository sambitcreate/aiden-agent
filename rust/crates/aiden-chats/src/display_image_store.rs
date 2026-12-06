//! port-of: main/services/display-image-artifact-store.test.ts

//! Durable payload staging for non-replayable display effects
//! (`main/services/display-image-artifact-store.ts`).
//!
//! A generated image is staged before the assistant message that carries it is committed, so a
//! crash between the two does not lose the paid image. Startup recovery turns leftover records into
//! an interrupted assistant message; an unreadable or unsupported file is quarantined beside itself
//! and a clean store takes its place.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::store::{DataStore, DataStoreOptions, RootResolver};
use aiden_fs::time::iso_string;
use aiden_json::{Object, Value};

use crate::chat_artifacts::{
    ChatImageArtifact, MAX_ATTACHMENTS_PER_MESSAGE, MAX_DISPLAY_IMAGE_BYTES_PER_CHAT, MAX_DISPLAY_IMAGE_PIXELS,
    MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT, MAX_DISPLAY_IMAGES_PER_CHAT, displayed_assistant_image_usage,
    parse_chat_image_artifact_v1, stored_attachment_ids, validate_display_image_dimensions,
};

/// `STORE_VERSION`.
pub const STORE_VERSION: f64 = 1.0;
/// `STORE_FILE`.
pub const DISPLAY_IMAGE_ARTIFACT_FILE: &str = "display-image-artifacts.json";
const MAX_STORE_BYTES: u64 = 48 * 1024 * 1024;
/// `MAX_STAGED_ARTIFACTS`.
pub const MAX_STAGED_ARTIFACTS: usize = 100;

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

fn string_field<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

fn number_field(value: &Value, key: &str) -> Option<f64> {
    match value.get(key) {
        Some(Value::Number(number)) => Some(*number),
        _ => None,
    }
}

fn has_exact_keys(value: &Value, required: &[&str], optional: &[&str]) -> bool {
    let Some(object) = value.as_object() else { return false };
    object.keys().map(String::as_str).all(|key| required.contains(&key) || optional.contains(&key))
        && required.iter().all(|key| object.contains_key(key))
}

/// `boundedIdentity`: a non-empty, trimmed, control-free identity of at most 256 characters.
pub fn bounded_identity(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 256
        && value.trim() == value
        && !value.chars().any(|ch| (ch as u32) <= 0x1f || ch == '\u{7f}')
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

impl StagedDisplayImageArtifact {
    fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("version".to_owned(), Value::from(STORE_VERSION));
        object.insert("chatId".to_owned(), Value::from(self.chat_id.as_str()));
        object.insert("generationId".to_owned(), Value::from(self.generation_id.as_str()));
        if let Some(model) = &self.model {
            object.insert("model".to_owned(), Value::from(model.as_str()));
        }
        object.insert("artifact".to_owned(), self.artifact.to_value());
        object.insert("pixels".to_owned(), Value::from(self.pixels as f64));
        object.insert("stagedAt".to_owned(), Value::from(self.staged_at));
        Value::Object(object)
    }
}

fn parse_record(value: &Value) -> Option<StagedDisplayImageArtifact> {
    if !has_exact_keys(value, &["version", "chatId", "generationId", "artifact", "pixels", "stagedAt"], &["model"])
        || number_field(value, "version") != Some(STORE_VERSION)
    {
        return None;
    }
    let chat_id = string_field(value, "chatId")?;
    let generation_id = string_field(value, "generationId")?;
    if !bounded_identity(chat_id) || !bounded_identity(generation_id) {
        return None;
    }
    if let Some(model) = value.get("model")
        && (model.as_str().is_none() || model.as_str().is_some_and(|m| m.chars().count() > 512))
    {
        return None;
    }
    let pixels = number_field(value, "pixels")?;
    if !pixels.is_finite() || pixels.fract() != 0.0 || !(1.0..=MAX_DISPLAY_IMAGE_PIXELS as f64).contains(&pixels) {
        return None;
    }
    let staged_at = number_field(value, "stagedAt")?;
    if !staged_at.is_finite() || staged_at < 0.0 {
        return None;
    }
    let artifact = parse_chat_image_artifact_v1(value.get("artifact")?)?;
    let bytes = artifact.attachment.bytes()?;
    let dimensions =
        validate_display_image_dimensions(&bytes, &artifact.attachment.mime_type, &artifact.attachment.name).ok()?;
    if dimensions.0 * dimensions.1 != pixels as u64 {
        return None;
    }
    Some(StagedDisplayImageArtifact {
        chat_id: chat_id.to_owned(),
        generation_id: generation_id.to_owned(),
        model: value.get("model").and_then(Value::as_str).map(str::to_owned),
        artifact,
        pixels: pixels as u64,
        staged_at,
    })
}

/// The parsed on-disk database.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayImageArtifactDatabase {
    /// The revision, bumped on every content change.
    pub revision: u64,
    /// The records.
    pub records: Vec<StagedDisplayImageArtifact>,
}

fn empty_database() -> Value {
    Value::Object(Object::from_iter([
        ("version".to_owned(), Value::from(STORE_VERSION)),
        ("revision".to_owned(), Value::from(0.0)),
        ("records".to_owned(), Value::Array(Vec::new())),
    ]))
}

/// `parseDatabase`.
pub fn parse_database(value: &Value) -> Option<DisplayImageArtifactDatabase> {
    if !has_exact_keys(value, &["version", "revision", "records"], &[])
        || number_field(value, "version") != Some(STORE_VERSION)
    {
        return None;
    }
    let revision = number_field(value, "revision")?;
    if !revision.is_finite() || revision.fract() != 0.0 || revision < 0.0 {
        return None;
    }
    let records = value.get("records")?.as_array()?;
    if records.len() > MAX_STAGED_ARTIFACTS {
        return None;
    }
    let parsed: Vec<StagedDisplayImageArtifact> = records.iter().map(parse_record).collect::<Option<_>>()?;
    let mut ids = std::collections::HashSet::new();
    if !parsed.iter().all(|record| ids.insert(record.artifact.attachment.id.clone())) {
        return None;
    }
    let bytes: u64 = parsed.iter().map(|record| record.artifact.attachment.size).sum();
    let pixels: u64 = parsed.iter().map(|record| record.pixels).sum();
    if bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT || pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT {
        return None;
    }
    Some(DisplayImageArtifactDatabase { revision: revision as u64, records: parsed })
}

fn database_value(revision: u64, records: &[StagedDisplayImageArtifact]) -> Value {
    Value::Object(Object::from_iter([
        ("version".to_owned(), Value::from(STORE_VERSION)),
        ("revision".to_owned(), Value::from(revision as f64)),
        ("records".to_owned(), Value::Array(records.iter().map(StagedDisplayImageArtifact::to_value).collect())),
    ]))
}

fn staged_usage(records: &[StagedDisplayImageArtifact]) -> (u64, u64, u64) {
    records.iter().fold((0, 0, 0), |(bytes, count, pixels), record| {
        (bytes + record.artifact.attachment.size, count + 1, pixels + record.pixels)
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
    /// The file name (`display-image-artifacts.json`).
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

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `DisplayImageArtifactStore`.
pub struct DisplayImageArtifactStore {
    options: DisplayImageStoreOptions,
    data: Mutex<DataStore<Value>>,
    initialized: Mutex<bool>,
    unavailable_reason: Mutex<Option<String>>,
    quarantined_path: Mutex<Option<String>>,
}

fn create_data_store(options: &DisplayImageStoreOptions) -> DataStore<Value> {
    let store_options = DataStoreOptions::<Value> {
        max_bytes: Some(MAX_STORE_BYTES),
        file_mode: Some(0o600),
        normalize: Some(Arc::new(|value: &Value| {
            parse_database(value)
                .map_or_else(empty_database, |database| database_value(database.revision, &database.records))
        })),
        is_safe: Some(Arc::new(|value: &Value| parse_database(value).is_some())),
        reject_corrupt_write: true,
        reject_unsafe_write: true,
        ..Default::default()
    };
    DataStore::new(options.filename.clone(), empty_database(), options.root.clone(), store_options)
}

impl DisplayImageArtifactStore {
    /// `new DisplayImageArtifactStore(options)`.
    pub fn new(options: DisplayImageStoreOptions) -> Self {
        let data = create_data_store(&options);
        Self {
            options,
            data: Mutex::new(data),
            initialized: Mutex::new(false),
            unavailable_reason: Mutex::new(None),
            quarantined_path: Mutex::new(None),
        }
    }

    /// A store rooted at a fixed directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self::new(DisplayImageStoreOptions::at(root))
    }

    fn database(&self) -> Result<DisplayImageArtifactDatabase, DisplayImageStoreError> {
        let value = lock(&self.data).load()?;
        Ok(parse_database(&value).unwrap_or(DisplayImageArtifactDatabase { revision: 0, records: Vec::new() }))
    }

    fn quarantine_invalid_store(&self, reason: &str) -> bool {
        let source = match lock(&self.data).path() {
            Ok(path) => path,
            Err(_) => return false,
        };
        let stamp = iso_string((self.options.now)() as i64).replace([':', '.'], "-");
        let preserved = format!("{}.invalid-{stamp}-{}", source.display(), (self.options.ids).uuid());
        let outcome = (|| -> Result<(), DisplayImageStoreError> {
            fs::rename(&source, &preserved).map_err(|error| message(error.to_string()))?;
            let replacement = create_data_store(&self.options);
            replacement.load()?;
            if replacement.loaded_from_corrupt_file()? || replacement.loaded_from_unsafe_file()? {
                return Err(message("The replacement display-image artifact store is unavailable."));
            }
            *lock(&self.data) = replacement;
            *lock(&self.quarantined_path) = Some(preserved.clone());
            Ok(())
        })();
        match outcome {
            Ok(()) => true,
            Err(error) => {
                *lock(&self.unavailable_reason) =
                    Some(format!("{reason} Aiden could not move {} to {preserved}: {error}", source.display()));
                false
            }
        }
    }

    /// `initialize()`.
    pub fn initialize(&self) -> Result<(), DisplayImageStoreError> {
        if *lock(&self.initialized) {
            return Ok(());
        }
        lock(&self.data).load()?;
        let corrupt = lock(&self.data).loaded_from_corrupt_file()?;
        let unsafe_file = lock(&self.data).loaded_from_unsafe_file()?;
        let reason = if corrupt {
            Some("Display-image artifact staging is unreadable.")
        } else if unsafe_file {
            Some("Display-image artifact staging has an unsupported shape.")
        } else {
            None
        };
        if let Some(reason) = reason
            && !self.quarantine_invalid_store(reason)
        {
            let mut unavailable = lock(&self.unavailable_reason);
            if unavailable.is_none() {
                *unavailable = Some(reason.to_owned());
            }
        }
        *lock(&self.initialized) = true;
        Ok(())
    }

    fn require_initialized(&self) -> Result<(), DisplayImageStoreError> {
        if !*lock(&self.initialized) {
            return Err(message("Display-image artifact staging is not initialized."));
        }
        Ok(())
    }

    /// `availability()`: whether staging and recovery may run.
    pub fn availability(&self) -> Result<DisplayImageAvailability, DisplayImageStoreError> {
        self.require_initialized()?;
        Ok(match &*lock(&self.unavailable_reason) {
            Some(reason) => DisplayImageAvailability::Unavailable(reason.clone()),
            None => DisplayImageAvailability::Available,
        })
    }

    /// `quarantinedPath()`.
    pub fn quarantined_path(&self) -> Result<Option<String>, DisplayImageStoreError> {
        self.require_initialized()?;
        Ok(lock(&self.quarantined_path).clone())
    }

    fn require_available(&self) -> Result<(), DisplayImageStoreError> {
        self.require_initialized()?;
        if let Some(reason) = &*lock(&self.unavailable_reason) {
            return Err(message(reason.clone()));
        }
        Ok(())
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
        self.require_available()?;
        let mut object = Object::new();
        object.insert("version".to_owned(), Value::from(STORE_VERSION));
        object.insert("chatId".to_owned(), Value::from(chat_id));
        object.insert("generationId".to_owned(), Value::from(generation_id));
        if let Some(model) = model {
            object.insert("model".to_owned(), Value::from(model));
        }
        object.insert("artifact".to_owned(), artifact.to_value());
        object.insert("pixels".to_owned(), Value::from(pixels as f64));
        object.insert("stagedAt".to_owned(), Value::from((self.options.now)()));
        let parsed = parse_record(&Value::Object(object))
            .ok_or_else(|| message("Invalid display-image artifact staging payload."))?;
        let id = parsed.artifact.attachment.id.clone();
        let data = lock(&self.data);
        let inserted = data.update(
            move |value| {
                let mut database =
                    parse_database(value).unwrap_or(DisplayImageArtifactDatabase { revision: 0, records: Vec::new() });
                if let Some(existing) = database.records.iter().find(|record| record.artifact.attachment.id == id) {
                    if existing.chat_id == parsed.chat_id
                        && existing.generation_id == parsed.generation_id
                        && existing.model == parsed.model
                        && existing.pixels == parsed.pixels
                        && existing.artifact == parsed.artifact
                    {
                        return Ok::<bool, aiden_fs::StoreError>(false);
                    }
                    return Err(aiden_fs::StoreError::other("Display-image artifact identity was reused."));
                }
                if database.records.len() >= MAX_STAGED_ARTIFACTS {
                    return Err(aiden_fs::StoreError::other("Display-image artifact staging is at capacity."));
                }
                let bytes: u64 = database.records.iter().map(|record| record.artifact.attachment.size).sum::<u64>()
                    + parsed.artifact.attachment.size;
                let pixels: u64 = database.records.iter().map(|record| record.pixels).sum::<u64>() + parsed.pixels;
                if bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT || pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT {
                    return Err(aiden_fs::StoreError::other(
                        "Display-image artifact staging reached its process-wide limit.",
                    ));
                }
                database.records.push(parsed);
                database.revision += 1;
                *value = database_value(database.revision, &database.records);
                Ok(true)
            },
            &|| true,
            None,
        )?;
        drop(data);
        Ok(if inserted { "inserted" } else { "existing" })
    }

    /// `remove(chatId, artifactIds)`.
    pub fn remove(&self, chat_id: &str, artifact_ids: &[String]) -> Result<(), DisplayImageStoreError> {
        self.require_available()?;
        if !bounded_identity(chat_id) || artifact_ids.iter().any(|id| !bounded_identity(id)) {
            return Err(message("Invalid display-image artifact cleanup identity."));
        }
        let ids: std::collections::HashSet<String> = artifact_ids.iter().cloned().collect();
        if ids.is_empty() {
            return Ok(());
        }
        let chat = chat_id.to_owned();
        lock(&self.data).mutate(move |value| {
            let mut database =
                parse_database(value).unwrap_or(DisplayImageArtifactDatabase { revision: 0, records: Vec::new() });
            let before = database.records.len();
            database.records.retain(|record| record.chat_id != chat || !ids.contains(&record.artifact.attachment.id));
            if database.records.len() != before {
                database.revision += 1;
                *value = database_value(database.revision, &database.records);
            }
            Ok::<(), aiden_fs::StoreError>(())
        })?;
        Ok(())
    }

    /// `deleteChat(chatId)`.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), DisplayImageStoreError> {
        self.require_available()?;
        if !bounded_identity(chat_id) {
            return Ok(());
        }
        let chat = chat_id.to_owned();
        lock(&self.data).mutate(move |value| {
            let mut database =
                parse_database(value).unwrap_or(DisplayImageArtifactDatabase { revision: 0, records: Vec::new() });
            let before = database.records.len();
            database.records.retain(|record| record.chat_id != chat);
            if database.records.len() != before {
                database.revision += 1;
                *value = database_value(database.revision, &database.records);
            }
            Ok::<(), aiden_fs::StoreError>(())
        })?;
        Ok(())
    }

    /// `pending()`.
    pub fn pending(&self) -> Result<Vec<StagedDisplayImageArtifact>, DisplayImageStoreError> {
        self.require_available()?;
        Ok(self.database()?.records)
    }

    /// `pendingChatIds()`.
    pub fn pending_chat_ids(&self) -> Result<Vec<String>, DisplayImageStoreError> {
        let mut ids = Vec::new();
        for record in self.pending()? {
            if !ids.contains(&record.chat_id) {
                ids.push(record.chat_id);
            }
        }
        Ok(ids)
    }

    /// `usageByChat(chatId)`.
    pub fn usage_by_chat(&self, chat_id: &str) -> Result<DisplayImageArtifactUsage, DisplayImageStoreError> {
        self.require_available()?;
        if !bounded_identity(chat_id) {
            return Err(message("Invalid display-image artifact chat identity."));
        }
        let records: Vec<StagedDisplayImageArtifact> =
            self.database()?.records.into_iter().filter(|record| record.chat_id == chat_id).collect();
        let (bytes, count, pixels) = staged_usage(&records);
        Ok(DisplayImageArtifactUsage { bytes, count, pixels })
    }

    /// `hasPending(chatId)`.
    pub fn has_pending(&self, chat_id: &str) -> Result<bool, DisplayImageStoreError> {
        self.require_initialized()?;
        if !bounded_identity(chat_id) {
            return Err(message("Invalid display-image artifact chat identity."));
        }
        if lock(&self.unavailable_reason).is_some() {
            return Ok(true);
        }
        Ok(self.usage_by_chat(chat_id)?.count > 0)
    }

    /// `recover(chats, append)`: append an interrupted assistant message per generation.
    pub fn recover(
        &self,
        chats: &[DisplayImageRecoveryChat],
        append: &mut dyn FnMut(RecoveredDisplayImageMessage) -> Result<(), DisplayImageStoreError>,
    ) -> Result<(), DisplayImageStoreError> {
        self.require_available()?;
        let records = self.pending()?;
        let mut records_by_chat: Vec<(String, Vec<StagedDisplayImageArtifact>)> = Vec::new();
        for record in records {
            match records_by_chat.iter_mut().find(|(id, _)| *id == record.chat_id) {
                Some((_, group)) => group.push(record),
                None => records_by_chat.push((record.chat_id.clone(), vec![record])),
            }
        }
        for (chat_id, group) in records_by_chat {
            let Some(chat) = chats.iter().find(|chat| chat.id == chat_id) else { continue };
            let persisted = stored_attachment_ids(&chat.messages);
            let pending: Vec<StagedDisplayImageArtifact> =
                group.iter().filter(|record| !persisted.contains(&record.artifact.attachment.id)).cloned().collect();
            let (persisted_bytes, persisted_count, persisted_pixels) = displayed_assistant_image_usage(&chat.messages);
            let (recovery_bytes, recovery_count, recovery_pixels) = staged_usage(&pending);
            if persisted_bytes + recovery_bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT
                || persisted_count + recovery_count > MAX_DISPLAY_IMAGES_PER_CHAT
                || persisted_pixels + recovery_pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT
            {
                return Err(message(format!("Recovered image artifacts would exceed chat {chat_id}'s limits.")));
            }
            let mut generations: Vec<(String, Vec<StagedDisplayImageArtifact>)> = Vec::new();
            for record in pending {
                match generations.iter_mut().find(|(id, _)| *id == record.generation_id) {
                    Some((_, generation)) => generation.push(record),
                    None => generations.push((record.generation_id.clone(), vec![record])),
                }
            }
            generations.sort_by(|left, right| {
                let left_min = left.1.iter().map(|record| record.staged_at).fold(f64::INFINITY, f64::min);
                let right_min = right.1.iter().map(|record| record.staged_at).fold(f64::INFINITY, f64::min);
                left_min.partial_cmp(&right_min).unwrap_or(std::cmp::Ordering::Equal)
            });
            for (_, generation) in generations {
                let mut offset = 0usize;
                while offset < generation.len() {
                    let end = (offset + MAX_ATTACHMENTS_PER_MESSAGE).min(generation.len());
                    let chunk = &generation[offset..end];
                    if !chunk.is_empty() {
                        let created_at = chunk.iter().map(|record| record.staged_at).fold(f64::INFINITY, f64::min);
                        append(RecoveredDisplayImageMessage {
                            chat_id: chat_id.clone(),
                            attachments: chunk.iter().map(|record| record.artifact.attachment.to_value()).collect(),
                            created_at,
                            model: chunk[0].model.clone(),
                        })?;
                    }
                    offset = end;
                }
            }
            let ids: Vec<String> = group.iter().map(|record| record.artifact.attachment.id.clone()).collect();
            self.remove(&chat_id, &ids)?;
        }
        Ok(())
    }

    /// The backing file's path.
    pub fn path(&self) -> Result<PathBuf, DisplayImageStoreError> {
        Ok(lock(&self.data).path()?)
    }
}
