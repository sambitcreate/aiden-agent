//! Durable staging and storage for Generative UI HTML artifacts
//! (`main/services/generative-ui-artifact-store.ts`).
//!
//! `generative-ui-artifacts-v2.json` lists the artifacts and `generative-ui-artifacts-blobs/` holds
//! their HTML by SHA-256, shared by copies. `generative-ui-artifacts.json` is the older list with
//! the HTML inline; see `artifact_index`. These are the only durable copies of the HTML a chat
//! shows, so an unreadable list is kept and blocks the store instead of being replaced.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, SystemClock};
use aiden_fs::StoreError;
use aiden_fs::sha256::sha256_hex;
use aiden_fs::store::{DataStore, DataStoreOptions, RootResolver};
use aiden_genui_core::bridge::{MAX_INLINE_VISUAL_HEIGHT, MIN_INLINE_VISUAL_HEIGHT};
use aiden_genui_core::generative_ui::{
    HTML_ARTIFACT_MIME_TYPE, MAX_HTML_ARTIFACT_BYTES, MAX_HTML_ARTIFACT_BYTES_PER_CHAT, MAX_HTML_ARTIFACTS_PER_CHAT,
    is_html_artifact_media_id, is_html_artifact_title,
};
use aiden_genui_core::html::validate_generative_ui_html;
use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::artifact_index::{ArtifactFiles, ArtifactRow, Payload, bounded_identity, parse_hash, parse_head};
use crate::chat_artifacts::{CHAT_ARTIFACT_VERSION, MAX_ARTIFACT_ID_CHARS};

/// `STORE_FILE`: the older list, with the HTML inline.
pub const GENERATIVE_UI_ARTIFACT_FILE: &str = "generative-ui-artifacts.json";
const HEIGHTS_FILE: &str = "generative-ui-artifact-heights.json";
const MAX_HEIGHTS_BYTES: u64 = 512 * 1024;
/// One visual's height is rewritten at most once in this long (`HEIGHT_WRITE_INTERVAL_MS`).
const HEIGHT_WRITE_INTERVAL_MS: i64 = 5_000;
const MAX_STORE_BYTES: u64 = 48 * 1024 * 1024;
const MAX_STORE_RECORDS: usize = 2_000;
const MAX_UNCOMMITTED_ARTIFACTS: usize = 200;
const COPY_GENERATION_PREFIX: &str = "chat-copy:";
const AT_CAPACITY: &str = "Generative UI artifact storage is at capacity.";
const INVALID_PAYLOAD: &str = "Invalid generative-ui artifact staging payload.";
const IDENTITY_REUSED: &str = "Generative UI artifact identity was reused.";

/// Errors from the generative UI artifact store.
#[derive(Debug, thiserror::Error)]
pub enum GenerativeUiStoreError {
    /// A refusal with the TS message.
    #[error("{0}")]
    Message(String),
    /// A durable-store failure.
    #[error(transparent)]
    Store(#[from] aiden_fs::StoreError),
}

fn err_msg(text: impl Into<String>) -> GenerativeUiStoreError {
    GenerativeUiStoreError::Message(text.into())
}

/// `ChatHtmlArtifactV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatHtmlArtifact {
    /// Artifact id.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Always `"text/html"`.
    pub mime_type: String,
    /// UTF-8 byte length of HTML.
    pub size: u64,
    /// Opaque media id.
    pub media_id: String,
}

impl ChatHtmlArtifact {
    /// Serialize to `aiden_json::Value` in TS key order.
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::from(CHAT_ARTIFACT_VERSION));
        obj.insert("kind", Value::from("html"));
        obj.insert("id", Value::from(self.id.as_str()));
        obj.insert("title", Value::from(self.title.as_str()));
        obj.insert("mimeType", Value::from(self.mime_type.as_str()));
        obj.insert("size", Value::from(self.size as f64));
        obj.insert("mediaId", Value::from(self.media_id.as_str()));
        Value::Object(obj)
    }
}

/// `parseChatHtmlArtifactV1`.
pub fn parse_chat_html_artifact_v1(value: &Value) -> Option<ChatHtmlArtifact> {
    let obj = value.as_object()?;
    const KEYS: [&str; 7] = ["version", "kind", "id", "title", "mimeType", "size", "mediaId"];
    if obj.len() != KEYS.len() || !KEYS.iter().all(|k| obj.contains_key(k)) {
        return None;
    }
    if obj.get("version").and_then(Value::as_f64) != Some(CHAT_ARTIFACT_VERSION) {
        return None;
    }
    if obj.get("kind").and_then(Value::as_str) != Some("html") {
        return None;
    }
    let id = obj.get("id").and_then(Value::as_str)?;
    if id.is_empty() || id.chars().count() > MAX_ARTIFACT_ID_CHARS {
        return None;
    }
    let title = obj.get("title").and_then(Value::as_str)?;
    if !is_html_artifact_title(title) {
        return None;
    }
    let mime_type = obj.get("mimeType").and_then(Value::as_str)?;
    if mime_type != HTML_ARTIFACT_MIME_TYPE {
        return None;
    }
    let size = obj.get("size").and_then(Value::as_f64)?;
    if !size.is_finite() || size.fract() != 0.0 || size < 1.0 || size > MAX_HTML_ARTIFACT_BYTES as f64 {
        return None;
    }
    let media_id = obj.get("mediaId").and_then(Value::as_str)?;
    if !is_html_artifact_media_id(media_id) {
        return None;
    }
    Some(ChatHtmlArtifact {
        id: id.to_owned(),
        title: title.to_owned(),
        mime_type: mime_type.to_owned(),
        size: size as u64,
        media_id: media_id.to_owned(),
    })
}

/// Parse an array of `ChatHtmlArtifactV1` leniently (dropping invalid entries).
pub fn parse_chat_html_artifacts(value: Option<&Value>) -> Option<Vec<Value>> {
    let arr = value?.as_array()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in arr.iter().take(MAX_HTML_ARTIFACTS_PER_CHAT) {
        let Some(artifact) = parse_chat_html_artifact_v1(entry) else { continue };
        if !seen.insert(artifact.media_id.clone()) {
            continue;
        }
        out.push(artifact.to_value());
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Availability status of the durable HTML store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreAvailability {
    /// Store is healthy and writable.
    Available,
    /// Store loaded from a corrupt or unsupported file and fails closed.
    Unavailable {
        /// Exact TS error reason.
        reason: String,
    },
}

/// Result of `stage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageOutcome {
    /// Newly inserted.
    Inserted,
    /// Replaced an existing uncommitted record with the same chat/generation/title.
    Replaced,
    /// Identical record already existed.
    Existing,
}

/// One staged HTML artifact record.
#[derive(Debug, Clone, PartialEq)]
pub struct StagedHtmlArtifact {
    /// Owning chat id.
    pub chat_id: String,
    /// Generation id.
    pub generation_id: String,
    /// Optional model name.
    pub model: Option<String>,
    /// Artifact metadata.
    pub artifact: ChatHtmlArtifact,
    /// Raw HTML bytes as UTF-8.
    pub html: String,
    /// Whether committed to a chat message.
    pub committed: bool,
    /// Epoch ms when staged.
    pub staged_at: f64,
}

/// Input to `stage`.
#[derive(Debug, Clone)]
pub struct StageHtmlInput<'a> {
    /// Chat id.
    pub chat_id: &'a str,
    /// Generation id.
    pub generation_id: &'a str,
    /// Optional model name.
    pub model: Option<&'a str>,
    /// Artifact metadata.
    pub artifact: ChatHtmlArtifact,
    /// HTML content.
    pub html: &'a str,
}

/// Minimal chat view for recovery.
#[derive(Debug, Clone)]
pub struct RecoveryChat {
    /// Chat id.
    pub id: String,
    /// Messages carrying optional `htmlArtifacts`.
    pub messages: Vec<RecoveryMessage>,
}

impl RecoveryChat {
    /// The stored chat `id` as recovery reads it: each message's role and its valid visuals.
    pub fn of(id: &str, messages: &[Value]) -> Self {
        let messages = messages
            .iter()
            .map(|message| RecoveryMessage {
                role: message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned(),
                html_artifacts: message
                    .get("htmlArtifacts")
                    .and_then(Value::as_array)
                    .map(|entries| entries.iter().filter_map(parse_chat_html_artifact_v1).collect())
                    .unwrap_or_default(),
            })
            .collect();
        Self { id: id.to_owned(), messages }
    }
}

/// Minimal message view for recovery.
#[derive(Debug, Clone)]
pub struct RecoveryMessage {
    /// Role (`"assistant"`, `"user"`).
    pub role: String,
    /// Persisted HTML artifacts on this message.
    pub html_artifacts: Vec<ChatHtmlArtifact>,
}

/// Message passed to recovery's `append` callback.
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredHtmlMessage {
    /// Chat id.
    pub chat_id: String,
    /// HTML artifacts recovered for this generation.
    pub html_artifacts: Vec<ChatHtmlArtifact>,
    /// Earliest `stagedAt` in the generation.
    pub created_at: f64,
    /// Optional model name.
    pub model: Option<String>,
}

/// `remappedHtmlArtifactMediaId`.
pub fn remapped_html_artifact_media_id(target_chat_id: &str, source_media_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(target_chat_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(source_media_id.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex
}

fn copy_generation_id(source_chat_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source_chat_id.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{COPY_GENERATION_PREFIX}{hex}")
}

/// Where a row's HTML is.
#[derive(Debug, Clone, PartialEq)]
enum HtmlBody {
    Inline(Arc<str>),
    /// Its SHA-256, which names its file.
    Blob(String),
}

/// One listed artifact.
#[derive(Debug, Clone, PartialEq)]
struct HtmlRow {
    chat_id: String,
    generation_id: String,
    model: Option<String>,
    artifact: ChatHtmlArtifact,
    body: HtmlBody,
    committed: bool,
    staged_at: f64,
}

impl ArtifactRow for HtmlRow {
    fn parse(value: &Value, payload: Payload, version: f64) -> Option<Self> {
        let body_key = match payload {
            Payload::Inline => "html",
            Payload::Blob => "htmlHash",
        };
        let head = parse_head(value, version, &["artifact", "committed", body_key])?;
        let artifact = parse_chat_html_artifact_v1(value.get("artifact")?)?;
        let body = match payload {
            Payload::Inline => {
                let html = value.get("html").and_then(Value::as_str)?;
                HtmlBody::Inline(is_body_of(html.as_bytes(), &artifact).then(|| html.into())?)
            }
            Payload::Blob => HtmlBody::Blob(parse_hash(value, "htmlHash")?),
        };
        Some(Self {
            chat_id: head.chat_id,
            generation_id: head.generation_id,
            model: head.model,
            artifact,
            body,
            committed: value.get("committed").and_then(Value::as_bool)?,
            staged_at: head.staged_at,
        })
    }

    fn to_value(&self) -> Value {
        let (payload, body_key, body) = match &self.body {
            HtmlBody::Inline(html) => (Payload::Inline, "html", html.as_ref()),
            HtmlBody::Blob(hash) => (Payload::Blob, "htmlHash", hash.as_str()),
        };
        let mut object = Object::new();
        object.insert("version", Value::from(payload.version()));
        object.insert("chatId", Value::from(self.chat_id.as_str()));
        object.insert("generationId", Value::from(self.generation_id.as_str()));
        if let Some(model) = &self.model {
            object.insert("model", Value::from(model.as_str()));
        }
        object.insert("artifact", self.artifact.to_value());
        object.insert(body_key, Value::from(body));
        object.insert("committed", Value::from(self.committed));
        object.insert("stagedAt", Value::from(self.staged_at));
        Value::Object(object)
    }

    fn media_id(&self) -> &str {
        &self.artifact.media_id
    }

    fn blob(&self) -> Option<&str> {
        match &self.body {
            HtmlBody::Inline(_) => None,
            HtmlBody::Blob(hash) => Some(hash),
        }
    }

    fn fit(rows: &[Self]) -> bool {
        rows.len() <= MAX_STORE_RECORDS && total_size(rows) <= MAX_STORE_BYTES
    }

    fn merge(&mut self, other: &Self) -> bool {
        let same =
            self.chat_id == other.chat_id && self.body == other.body && self.artifact.size == other.artifact.size;
        self.committed |= same && other.committed;
        same
    }
}

impl HtmlRow {
    /// Whether `other` is the same visual, drawn by the same generation of the same chat.
    fn is_from_same_generation(&self, other: &Self) -> bool {
        self.chat_id == other.chat_id && self.generation_id == other.generation_id
    }
}

fn is_body_of(html: &[u8], artifact: &ChatHtmlArtifact) -> bool {
    html.len() as u64 == artifact.size && html.len() <= MAX_HTML_ARTIFACT_BYTES && !html.contains(&0)
}

fn total_size<'a>(rows: impl IntoIterator<Item = &'a HtmlRow>) -> u64 {
    rows.into_iter().fold(0, |total, row| total.saturating_add(row.artifact.size))
}

fn refuse<T>(text: impl Into<String>) -> Result<T, StoreError> {
    Err(StoreError::other(text.into()))
}

/// Refuse rows that would put both lists together over the limits of the store or of their chat.
fn check_room(
    listed: &[HtmlRow],
    added: &[HtmlRow],
    chat_id: &str,
    too_many_uncommitted: &str,
) -> Result<(), StoreError> {
    let uncommitted = |rows: &[HtmlRow]| rows.iter().filter(|row| !row.committed).count();
    if uncommitted(added) > 0 && uncommitted(listed) + uncommitted(added) > MAX_UNCOMMITTED_ARTIFACTS {
        return refuse(too_many_uncommitted);
    }
    if listed.len() + added.len() > MAX_STORE_RECORDS {
        return refuse(AT_CAPACITY);
    }
    let in_chat = || listed.iter().filter(|row| row.chat_id == chat_id);
    if in_chat().count() + added.len() > MAX_HTML_ARTIFACTS_PER_CHAT {
        return refuse("This chat has reached its HTML artifact limit.");
    }
    if total_size(in_chat().chain(added)) > MAX_HTML_ARTIFACT_BYTES_PER_CHAT as u64 {
        return refuse("Generative UI artifact staging reached this chat's storage limit.");
    }
    if total_size(listed.iter().chain(added)) > MAX_STORE_BYTES {
        return refuse(AT_CAPACITY);
    }
    Ok(())
}

/// A visual's last settled height, so its frame opens at that size. Only a hint: this file is read
/// leniently and never blocks a visual.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredHeight {
    chat_id: String,
    media_id: String,
    height: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredHeights {
    version: u32,
    heights: Vec<StoredHeight>,
}

/// A height the chat could have measured: a whole number of pixels within the frame's bounds
/// (`isStoredVisualHeight`).
pub fn is_stored_visual_height(height: u32) -> bool {
    (MIN_INLINE_VISUAL_HEIGHT..=MAX_INLINE_VISUAL_HEIGHT).contains(&height)
}

/// `parseHeights`: every well-formed entry, the last one per visual, most recent last.
fn parse_heights(value: &Value) -> StoredHeights {
    let mut heights: Vec<StoredHeight> = Vec::new();
    for entry in value.get("heights").and_then(Value::as_array).into_iter().flatten() {
        let Ok(entry) = aiden_json::from_value_ref::<StoredHeight>(entry) else { continue };
        if bounded_identity(&entry.chat_id)
            && bounded_identity(&entry.media_id)
            && is_stored_visual_height(entry.height)
        {
            heights.retain(|kept| kept.chat_id != entry.chat_id || kept.media_id != entry.media_id);
            heights.push(entry);
        }
    }
    keep_newest_heights(&mut heights);
    StoredHeights { version: 1, heights }
}

fn keep_newest_heights(heights: &mut Vec<StoredHeight>) {
    heights.drain(..heights.len().saturating_sub(MAX_STORE_RECORDS));
}

struct Inner {
    files: ArtifactFiles<HtmlRow>,
    heights: DataStore<StoredHeights>,
    /// When each visual's height was last written in this run (most recent last).
    height_written_at: indexmap::IndexMap<(String, String), i64>,
    initialized: bool,
    unavailable_reason: Option<String>,
}

impl Inner {
    /// The row's HTML, unless its file is missing or was changed.
    fn html(&self, row: &HtmlRow) -> Option<String> {
        match &row.body {
            HtmlBody::Inline(html) => Some(html.to_string()),
            HtmlBody::Blob(hash) => self
                .files
                .payload(hash, MAX_HTML_ARTIFACT_BYTES as u64)
                .filter(|html| is_body_of(html, &row.artifact))
                .and_then(|html| String::from_utf8(html).ok()),
        }
    }

    /// Change the kept heights. A failure loses only a hint.
    fn update_heights(&self, change: impl Fn(&mut Vec<StoredHeight>)) {
        let Ok(mut next) = self.heights.load() else { return };
        let before = next.heights.clone();
        change(&mut next.heights);
        if next.heights != before {
            keep_newest_heights(&mut next.heights);
            self.heights.save(next, &|| true).ok();
        }
    }
}

/// Options for `GenerativeUiArtifactStore`.
pub struct GenerativeUiArtifactStoreOptions {
    /// Root directory resolver.
    pub root: RootResolver,
    /// Optional clock override.
    pub clock: Arc<dyn Clock>,
}

impl GenerativeUiArtifactStoreOptions {
    /// Create options pointing at `root` with the system clock.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let dir = root.into();
        Self { root: Arc::new(move || dir.clone()), clock: Arc::new(SystemClock::new()) }
    }
}

/// `GenerativeUiArtifactStore`.
pub struct GenerativeUiArtifactStore {
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl GenerativeUiArtifactStore {
    /// Create a store instance (call `initialize()` before use).
    pub fn new(options: GenerativeUiArtifactStoreOptions) -> Self {
        let heights = DataStoreOptions::<StoredHeights> {
            max_bytes: Some(MAX_HEIGHTS_BYTES),
            file_mode: Some(0o600),
            compact: true,
            preserve_corrupt_file: false,
            normalize: Some(Arc::new(parse_heights)),
            ..Default::default()
        };
        let files = ArtifactFiles::new(
            options.root.clone(),
            GENERATIVE_UI_ARTIFACT_FILE,
            "html",
            "Generative UI artifact blob directory is invalid.",
        );
        let empty = StoredHeights { version: 1, heights: Vec::new() };
        Self {
            clock: options.clock,
            inner: Mutex::new(Inner {
                files,
                heights: DataStore::new(HEIGHTS_FILE, empty, options.root, heights),
                height_written_at: indexmap::IndexMap::new(),
                initialized: false,
                unavailable_reason: None,
            }),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Load and validate the durable backing files; fails closed on a corrupt or unsupported one.
    pub fn initialize(&self) -> Result<(), GenerativeUiStoreError> {
        let mut inner = self.inner();
        if inner.initialized {
            return Ok(());
        }
        // A failed move leaves the older list as it was, and the checks below report it.
        inner.files.move_interim_rows().ok();
        let (mut corrupt, mut unsupported) = (false, false);
        for list in [&inner.files.older, &inner.files.current] {
            list.load_shared()?;
            corrupt |= list.loaded_from_corrupt_file()?;
            unsupported |= list.loaded_from_unsafe_file()?;
        }
        inner.unavailable_reason = if corrupt {
            Some("Generative UI artifact staging is unreadable.".to_owned())
        } else if unsupported {
            Some("Generative UI artifact staging has an unsupported shape.".to_owned())
        } else {
            None
        };
        inner.initialized = true;
        Ok(())
    }

    fn initialized(&self) -> Result<MutexGuard<'_, Inner>, GenerativeUiStoreError> {
        let inner = self.inner();
        if inner.initialized { Ok(inner) } else { Err(err_msg("Generative UI artifact staging is not initialized.")) }
    }

    fn available(&self) -> Result<MutexGuard<'_, Inner>, GenerativeUiStoreError> {
        let inner = self.initialized()?;
        match &inner.unavailable_reason {
            Some(reason) => Err(err_msg(reason.clone())),
            None => Ok(inner),
        }
    }

    /// `availability()`.
    pub fn availability(&self) -> Result<StoreAvailability, GenerativeUiStoreError> {
        Ok(match &self.initialized()?.unavailable_reason {
            Some(reason) => StoreAvailability::Unavailable { reason: reason.clone() },
            None => StoreAvailability::Available,
        })
    }

    /// `stage(...)`.
    pub fn stage(&self, input: StageHtmlInput<'_>) -> Result<StageOutcome, GenerativeUiStoreError> {
        let mut inner = self.available()?;
        let inline = HtmlRow {
            chat_id: input.chat_id.to_owned(),
            generation_id: input.generation_id.to_owned(),
            model: input.model.map(str::to_owned),
            artifact: input.artifact,
            body: HtmlBody::Inline(input.html.into()),
            committed: false,
            staged_at: self.clock.now_ms() as f64,
        };
        let inline = HtmlRow::parse(&inline.to_value(), Payload::Inline, Payload::Inline.version())
            .ok_or_else(|| err_msg(INVALID_PAYLOAD))?;
        validate_generative_ui_html(input.html).map_err(err_msg)?;

        let older = inner.files.older.load_shared()?;
        if let Some(existing) = older.rows.iter().find(|row| row.media_id() == inline.media_id()) {
            let same_generation = existing.is_from_same_generation(&inline);
            if same_generation && existing.artifact.title == inline.artifact.title && !existing.committed {
                inner.files.change(|row| row.media_id() == inline.media_id(), |row| *row = inline.clone())?;
                return Ok(StageOutcome::Replaced);
            }
            let unchanged = same_generation && existing.body == inline.body && existing.artifact == inline.artifact;
            return if unchanged { Ok(StageOutcome::Existing) } else { Err(err_msg(IDENTITY_REUSED)) };
        }

        let hash = sha256_hex(input.html.as_bytes());
        let row = HtmlRow { body: HtmlBody::Blob(hash.clone()), ..inline };
        let outcome = inner.files.publish(&[(&hash, input.html.as_bytes())], |older, index| {
            if let Some(existing) = index.rows.iter_mut().find(|listed| listed.media_id() == row.media_id()) {
                let same_generation = existing.is_from_same_generation(&row);
                if same_generation && existing.artifact.title == row.artifact.title && !existing.committed {
                    *existing = row;
                    index.revision += 1;
                    return Ok(StageOutcome::Replaced);
                }
                let unchanged = same_generation && existing.body == row.body && existing.artifact == row.artifact;
                return if unchanged { Ok(StageOutcome::Existing) } else { refuse(IDENTITY_REUSED) };
            }
            let listed = [older, &index.rows].concat();
            let full = "Generative UI artifact staging is at capacity.";
            check_room(&listed, std::slice::from_ref(&row), &row.chat_id, full)?;
            index.rows.push(row);
            index.revision += 1;
            Ok(StageOutcome::Inserted)
        })?;
        Ok(outcome)
    }

    /// `commit(chatId, mediaIds)`.
    pub fn commit(&self, chat_id: &str, media_ids: &[&str]) -> Result<(), GenerativeUiStoreError> {
        let inner = self.available()?;
        if !bounded_identity(chat_id) || media_ids.iter().any(|id| !bounded_identity(id)) {
            return Err(err_msg("Invalid generative-ui artifact commit identity."));
        }
        let ids: HashSet<&str> = media_ids.iter().copied().collect();
        let staged = |row: &HtmlRow| row.chat_id == chat_id && !row.committed && ids.contains(row.media_id());
        Ok(inner.files.change(staged, |row| row.committed = true)?)
    }

    /// `htmlFor(chatId, mediaId)`. HTML that is missing or was changed on disk is `None`.
    pub fn html_for(&self, chat_id: &str, media_id: &str) -> Result<Option<String>, GenerativeUiStoreError> {
        let inner = self.available()?;
        let rows = inner.files.rows()?;
        Ok(rows.iter().find(|row| row.chat_id == chat_id && row.media_id() == media_id).and_then(|row| inner.html(row)))
    }

    /// `artifactFor(chatId, mediaId)`.
    pub fn artifact_for(
        &self,
        chat_id: &str,
        media_id: &str,
    ) -> Result<Option<ChatHtmlArtifact>, GenerativeUiStoreError> {
        let rows = self.available()?.files.rows()?;
        Ok(rows.into_iter().find(|row| row.chat_id == chat_id && row.media_id() == media_id).map(|row| row.artifact))
    }

    fn uncommitted(&self) -> Result<Vec<HtmlRow>, GenerativeUiStoreError> {
        let mut rows = self.available()?.files.rows()?;
        rows.retain(|row| !row.committed);
        Ok(rows)
    }

    /// `pending()`: the staged artifacts whose HTML can be read.
    pub fn pending(&self) -> Result<Vec<StagedHtmlArtifact>, GenerativeUiStoreError> {
        let rows = self.uncommitted()?;
        let inner = self.available()?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let html = inner.html(&row)?;
                Some(StagedHtmlArtifact {
                    chat_id: row.chat_id,
                    generation_id: row.generation_id,
                    model: row.model,
                    artifact: row.artifact,
                    html,
                    committed: row.committed,
                    staged_at: row.staged_at,
                })
            })
            .collect())
    }

    /// `usageByChat(chatId)`: bytes and number of the chat's staged, uncommitted visuals.
    pub fn usage_by_chat(&self, chat_id: &str) -> Result<(u64, usize), GenerativeUiStoreError> {
        let rows = self.uncommitted()?;
        if !bounded_identity(chat_id) {
            return Err(err_msg("Invalid generative-ui artifact chat identity."));
        }
        let own: Vec<HtmlRow> = rows.into_iter().filter(|row| row.chat_id == chat_id).collect();
        Ok((total_size(&own), own.len()))
    }

    /// `hasPending(chatId)`.
    pub fn has_pending(&self, chat_id: &str) -> Result<bool, GenerativeUiStoreError> {
        let unavailable = self.initialized()?.unavailable_reason.is_some();
        if !bounded_identity(chat_id) {
            return Err(err_msg("Invalid generative-ui artifact chat identity."));
        }
        Ok(unavailable || self.uncommitted()?.iter().any(|row| row.chat_id == chat_id))
    }

    /// `heightFor(chatId, mediaId)`: the visual's last settled height, or `None` when none was
    /// kept or the hint file is unreadable.
    pub fn height_for(&self, chat_id: &str, media_id: &str) -> Option<u32> {
        if !bounded_identity(chat_id) || !bounded_identity(media_id) {
            return None;
        }
        let inner = self.inner();
        let stored = inner.heights.load().ok()?;
        stored
            .heights
            .iter()
            .find(|entry| entry.chat_id == chat_id && entry.media_id == media_id)
            .map(|entry| entry.height)
    }

    /// `rememberHeight(chatId, mediaId, height)`: keeps a visual's settled height. Only a visual
    /// this chat still holds may have one, and an unchanged height writes nothing. Serialized with
    /// `delete_chat` via the store mutex so a late write never outlives its chat.
    pub fn remember_height(&self, chat_id: &str, media_id: &str, height: u32) -> Result<bool, GenerativeUiStoreError> {
        let mut inner = self.available()?;
        if !bounded_identity(chat_id) || !bounded_identity(media_id) || !is_stored_visual_height(height) {
            return Ok(false);
        }
        let rows = inner.files.rows()?;
        if !rows.iter().any(|row| row.chat_id == chat_id && row.media_id() == media_id) {
            return Ok(false);
        }
        let Ok(mut current) = inner.heights.load() else { return Ok(false) };
        if current
            .heights
            .iter()
            .find(|entry| entry.chat_id == chat_id && entry.media_id == media_id)
            .is_some_and(|entry| entry.height == height)
        {
            return Ok(true);
        }
        let key = (chat_id.to_owned(), media_id.to_owned());
        let now = self.clock.now_ms();
        if inner.height_written_at.get(&key).is_some_and(|last| now.saturating_sub(*last) < HEIGHT_WRITE_INTERVAL_MS) {
            return Ok(false);
        }
        current.heights.retain(|entry| entry.chat_id != chat_id || entry.media_id != media_id);
        current.heights.push(StoredHeight { chat_id: chat_id.to_owned(), media_id: media_id.to_owned(), height });
        keep_newest_heights(&mut current.heights);
        if inner.heights.save(current, &|| true).is_err() {
            // Only a first-paint hint is lost.
            return Ok(false);
        }
        inner.height_written_at.shift_remove(&key);
        inner.height_written_at.insert(key, now);
        if inner.height_written_at.len() > MAX_STORE_RECORDS {
            inner.height_written_at.shift_remove_index(0);
        }
        Ok(true)
    }

    /// `deleteChat(chatId)`.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), GenerativeUiStoreError> {
        let inner = self.available()?;
        inner.files.remove(|row| row.chat_id == chat_id)?;
        inner.update_heights(|heights| heights.retain(|entry| entry.chat_id != chat_id));
        Ok(())
    }

    /// `prepareSelectedCopy`.
    pub fn prepare_selected_copy(
        &self,
        source_chat_id: &str,
        target_chat_id: &str,
        media_ids: &[&str],
    ) -> Result<Vec<ChatHtmlArtifact>, GenerativeUiStoreError> {
        self.copy_selected(source_chat_id, target_chat_id, media_ids, false)
    }

    /// `duplicateSelected`.
    pub fn duplicate_selected(
        &self,
        source_chat_id: &str,
        target_chat_id: &str,
        media_ids: &[&str],
    ) -> Result<Vec<ChatHtmlArtifact>, GenerativeUiStoreError> {
        self.copy_selected(source_chat_id, target_chat_id, media_ids, true)
    }

    fn copy_selected(
        &self,
        source_chat_id: &str,
        target_chat_id: &str,
        media_ids: &[&str],
        committed: bool,
    ) -> Result<Vec<ChatHtmlArtifact>, GenerativeUiStoreError> {
        let mut inner = self.available()?;
        if !bounded_identity(source_chat_id) || !bounded_identity(target_chat_id) {
            return Err(err_msg("Invalid generative-ui artifact copy identity."));
        }
        let wanted: HashSet<&str> = media_ids.iter().copied().filter(|id| bounded_identity(id)).collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let mut source = inner.files.rows()?;
        source.retain(|row| row.chat_id == source_chat_id && row.committed && wanted.contains(row.media_id()));
        // Every payload is checked before anything is written.
        let html: Option<Vec<String>> = source.iter().map(|row| inner.html(row)).collect();
        let Some(html) = html.filter(|_| source.len() == wanted.len()) else {
            return Err(err_msg("Some HTML artifacts could not be copied."));
        };
        let hashes: Vec<String> = html.iter().map(|html| sha256_hex(html.as_bytes())).collect();
        let payloads: Vec<(&str, &[u8])> =
            hashes.iter().zip(&html).map(|(hash, html)| (hash.as_str(), html.as_bytes())).collect();
        let now_ms = self.clock.now_ms() as f64;
        let copies: Vec<HtmlRow> = source
            .into_iter()
            .zip(&hashes)
            .map(|(row, hash)| HtmlRow {
                chat_id: target_chat_id.to_owned(),
                generation_id: if committed { row.generation_id } else { copy_generation_id(source_chat_id) },
                model: row.model,
                artifact: ChatHtmlArtifact {
                    media_id: remapped_html_artifact_media_id(target_chat_id, &row.artifact.media_id),
                    ..row.artifact
                },
                body: HtmlBody::Blob(hash.clone()),
                committed,
                staged_at: now_ms,
            })
            .collect();
        inner.files.publish(&payloads, |older, index| {
            let listed = [older, &index.rows].concat();
            check_room(&listed, &copies, target_chat_id, "Too many HTML artifacts are awaiting recovery.")?;
            index.rows.extend_from_slice(&copies);
            index.revision += 1;
            Ok(())
        })?;
        // A copied visual opens at its source's height too.
        inner.update_heights(|heights| {
            let copied: Vec<StoredHeight> = heights
                .iter()
                .filter(|entry| entry.chat_id == source_chat_id && wanted.contains(entry.media_id.as_str()))
                .map(|entry| StoredHeight {
                    chat_id: target_chat_id.to_owned(),
                    media_id: remapped_html_artifact_media_id(target_chat_id, &entry.media_id),
                    height: entry.height,
                })
                .collect();
            heights.retain(|entry| {
                !copied.iter().any(|copy| copy.chat_id == entry.chat_id && copy.media_id == entry.media_id)
            });
            heights.extend(copied);
        });
        Ok(copies.into_iter().map(|row| row.artifact).collect())
    }

    /// Commit nothing until the HTML of every one of `rows` can be read.
    fn require_readable(&self, chat_id: &str, rows: &[HtmlRow]) -> Result<(), GenerativeUiStoreError> {
        let inner = self.available()?;
        match rows.iter().find(|row| inner.html(row).is_none()) {
            Some(row) => Err(err_msg(format!(
                "Recovered HTML artifact {} for chat {chat_id} is missing or unreadable.",
                row.media_id()
            ))),
            None => Ok(()),
        }
    }

    fn commit_rows(&self, chat_id: &str, rows: &[HtmlRow]) -> Result<(), GenerativeUiStoreError> {
        self.commit(chat_id, &rows.iter().map(ArtifactRow::media_id).collect::<Vec<_>>())
    }

    /// `reconcilePersisted(chat)`.
    pub fn reconcile_persisted(&self, chat: &RecoveryChat) -> Result<(), GenerativeUiStoreError> {
        let persisted_ids: HashSet<&str> =
            chat.messages.iter().flat_map(|m| m.html_artifacts.iter().map(|a| a.media_id.as_str())).collect();
        let mut staged = self.uncommitted()?;
        staged.retain(|row| row.chat_id == chat.id && persisted_ids.contains(row.media_id()));
        if staged.is_empty() {
            return Ok(());
        }
        self.require_readable(&chat.id, &staged)?;
        self.commit_rows(&chat.id, &staged)
    }

    /// `recover(chats, append)`.
    pub fn recover<F>(&self, chats: &[RecoveryChat], mut append: F) -> Result<(), GenerativeUiStoreError>
    where
        F: FnMut(RecoveredHtmlMessage) -> Result<(), String>,
    {
        let chat_by_id: HashMap<&str, &RecoveryChat> = chats.iter().map(|c| (c.id.as_str(), c)).collect();
        let mut by_chat: indexmap::IndexMap<String, Vec<HtmlRow>> = indexmap::IndexMap::new();
        for row in self.uncommitted()? {
            by_chat.entry(row.chat_id.clone()).or_default().push(row);
        }
        let mut first_error: Option<GenerativeUiStoreError> = None;
        for (chat_id, group) in by_chat {
            let res: Result<(), GenerativeUiStoreError> = (|| {
                let Some(&chat) = chat_by_id.get(chat_id.as_str()) else {
                    if group.iter().all(|r| r.generation_id.starts_with(COPY_GENERATION_PREFIX)) {
                        self.delete_chat(&chat_id)?;
                    }
                    return Ok(());
                };
                self.reconcile_persisted(chat)?;
                let mut remaining = self.uncommitted()?;
                remaining.retain(|row| row.chat_id == chat_id);
                if remaining.is_empty() {
                    return Ok(());
                }
                self.require_readable(&chat_id, &remaining)?;
                let persisted =
                    || chat.messages.iter().filter(|m| m.role == "assistant").flat_map(|m| &m.html_artifacts);
                let persisted_bytes: u64 = persisted().map(|a| a.size).sum();
                if persisted_bytes.saturating_add(total_size(&remaining)) > MAX_HTML_ARTIFACT_BYTES_PER_CHAT as u64
                    || persisted().count() + remaining.len() > MAX_HTML_ARTIFACTS_PER_CHAT
                {
                    return Err(err_msg(format!("Recovered HTML artifacts would exceed chat {chat_id}'s limits.")));
                }
                let mut by_gen: indexmap::IndexMap<String, Vec<HtmlRow>> = indexmap::IndexMap::new();
                for row in remaining {
                    by_gen.entry(row.generation_id.clone()).or_default().push(row);
                }
                let staged_at = |rows: &[HtmlRow]| rows.iter().map(|r| r.staged_at).fold(f64::INFINITY, f64::min);
                let mut generations: Vec<Vec<HtmlRow>> = by_gen.into_values().collect();
                generations.sort_by(|a, b| staged_at(a).total_cmp(&staged_at(b)));
                for generation in generations {
                    append(RecoveredHtmlMessage {
                        chat_id: chat_id.clone(),
                        html_artifacts: generation.iter().map(|r| r.artifact.clone()).collect(),
                        created_at: staged_at(&generation),
                        model: generation.first().and_then(|r| r.model.clone()),
                    })
                    .map_err(err_msg)?;
                    self.commit_rows(&chat_id, &generation)?;
                }
                Ok(())
            })();
            if let Err(err) = res
                && first_error.is_none()
            {
                first_error = Some(err);
            }
        }
        if let Some(err) = first_error { Err(err) } else { Ok(()) }
    }
}

/// Launch recovery hands each interrupted reply's visuals back to its chat (`index.ts`,
/// `payloadKey: "htmlArtifacts"`).
impl crate::staged_recovery::StagedArtifactRecoveryStore for GenerativeUiArtifactStore {
    fn pending_chat_ids(&self) -> Result<Vec<String>, String> {
        let rows = self.uncommitted().map_err(|error| error.to_string())?;
        let ids: indexmap::IndexSet<String> = rows.into_iter().map(|row| row.chat_id).collect();
        Ok(ids.into_iter().collect())
    }

    fn recover(
        &self,
        chats: &[Value],
        append: &mut dyn FnMut(crate::staged_recovery::RecoveredArtifact) -> Result<(), String>,
    ) -> Result<(), String> {
        let chats: Vec<RecoveryChat> = chats
            .iter()
            .filter_map(|chat| {
                let id = chat.get("id").and_then(Value::as_str)?;
                let messages = chat.get("messages").and_then(Value::as_array);
                Some(RecoveryChat::of(id, messages.map(Vec::as_slice).unwrap_or_default()))
            })
            .collect();
        GenerativeUiArtifactStore::recover(self, &chats, |message| {
            let artifacts = message.html_artifacts.iter().map(ChatHtmlArtifact::to_value).collect();
            append(crate::staged_recovery::RecoveredArtifact {
                chat_id: message.chat_id,
                created_at: message.created_at,
                model: message.model,
                payloads: aiden_json::Object::from_iter([("htmlArtifacts".to_owned(), Value::Array(artifacts))]),
            })
        })
        .map_err(|error| error.to_string())
    }
}
