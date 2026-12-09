//! Durable staging and storage for Generative UI HTML artifacts
//! (`main/services/generative-ui-artifact-store.ts`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, SystemClock};
use aiden_fs::store::{DataStore, DataStoreOptions, RootResolver};
use aiden_genui_core::generative_ui::{
    HTML_ARTIFACT_MIME_TYPE, MAX_HTML_ARTIFACT_BYTES, MAX_HTML_ARTIFACT_BYTES_PER_CHAT, MAX_HTML_ARTIFACTS_PER_CHAT,
    is_html_artifact_media_id, is_html_artifact_title,
};
use aiden_genui_core::html::validate_generative_ui_html;
use aiden_json::{Object, Value};
use sha2::{Digest as _, Sha256};

use crate::chat_artifacts::{CHAT_ARTIFACT_VERSION, MAX_ARTIFACT_ID_CHARS};
use crate::display_image_store::bounded_identity;

const STORE_VERSION: f64 = 1.0;
/// `STORE_FILE`.
pub const GENERATIVE_UI_ARTIFACT_FILE: &str = "generative-ui-artifacts.json";
const MAX_STORE_BYTES: u64 = 48 * 1024 * 1024;
const MAX_STORE_RECORDS: usize = 2_000;
const MAX_UNCOMMITTED_ARTIFACTS: usize = 200;
const COPY_GENERATION_PREFIX: &str = "chat-copy:";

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

impl StagedHtmlArtifact {
    fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::from(STORE_VERSION));
        obj.insert("chatId", Value::from(self.chat_id.as_str()));
        obj.insert("generationId", Value::from(self.generation_id.as_str()));
        if let Some(model) = &self.model {
            obj.insert("model", Value::from(model.as_str()));
        }
        obj.insert("artifact", self.artifact.to_value());
        obj.insert("html", Value::from(self.html.as_str()));
        obj.insert("committed", Value::from(self.committed));
        obj.insert("stagedAt", Value::from(self.staged_at));
        Value::Object(obj)
    }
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

fn empty_database_value() -> Value {
    let mut obj = Object::new();
    obj.insert("version", Value::from(STORE_VERSION));
    obj.insert("revision", Value::from(0.0));
    obj.insert("records", Value::Array(Vec::new()));
    Value::Object(obj)
}

fn has_exact_keys(obj: &Object, required: &[&str], optional: &[&str]) -> bool {
    obj.keys().map(String::as_str).all(|k| required.contains(&k) || optional.contains(&k))
        && required.iter().all(|k| obj.contains_key(k))
}

fn parse_record(value: &Value) -> Option<StagedHtmlArtifact> {
    let obj = value.as_object()?;
    const REQ: [&str; 7] = ["version", "chatId", "generationId", "artifact", "html", "committed", "stagedAt"];
    const OPT: [&str; 1] = ["model"];
    if !has_exact_keys(obj, &REQ, &OPT) {
        return None;
    }
    if obj.get("version").and_then(Value::as_f64) != Some(STORE_VERSION) {
        return None;
    }
    let chat_id = obj.get("chatId").and_then(Value::as_str).filter(|s| bounded_identity(s))?;
    let generation_id = obj.get("generationId").and_then(Value::as_str).filter(|s| bounded_identity(s))?;
    let model = match obj.get("model") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if s.chars().count() > 512 {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let html = obj.get("html").and_then(Value::as_str)?;
    let committed = obj.get("committed").and_then(Value::as_bool)?;
    let staged_at = obj.get("stagedAt").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)?;
    let artifact = parse_chat_html_artifact_v1(obj.get("artifact")?)?;
    if html.contains('\0') || html.len() as u64 != artifact.size || html.len() > MAX_HTML_ARTIFACT_BYTES {
        return None;
    }
    Some(StagedHtmlArtifact {
        chat_id: chat_id.to_owned(),
        generation_id: generation_id.to_owned(),
        model,
        artifact,
        html: html.to_owned(),
        committed,
        staged_at,
    })
}

struct Database {
    revision: u64,
    records: Vec<StagedHtmlArtifact>,
}

impl Database {
    fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::from(STORE_VERSION));
        obj.insert("revision", Value::from(self.revision as f64));
        obj.insert("records", Value::Array(self.records.iter().map(StagedHtmlArtifact::to_value).collect()));
        Value::Object(obj)
    }
}

fn parse_database(value: &Value) -> Option<Database> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["version", "revision", "records"], &[]) {
        return None;
    }
    if obj.get("version").and_then(Value::as_f64) != Some(STORE_VERSION) {
        return None;
    }
    let rev = obj.get("revision").and_then(Value::as_f64)?;
    if !rev.is_finite() || rev.fract() != 0.0 || rev < 0.0 || rev > 9_007_199_254_740_991.0 {
        return None;
    }
    let arr = obj.get("records").and_then(Value::as_array)?;
    if arr.len() > MAX_STORE_RECORDS {
        return None;
    }
    let mut records = Vec::with_capacity(arr.len());
    let mut ids = HashSet::new();
    let mut total_bytes = 0u64;
    for entry in arr {
        let rec = parse_record(entry)?;
        if !ids.insert(rec.artifact.media_id.clone()) {
            return None;
        }
        total_bytes = total_bytes.saturating_add(rec.artifact.size);
        if total_bytes > MAX_STORE_BYTES {
            return None;
        }
        records.push(rec);
    }
    Some(Database { revision: rev as u64, records })
}

struct Inner {
    initialized: bool,
    unavailable_reason: Option<String>,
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
    data: Mutex<DataStore<Value>>,
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl GenerativeUiArtifactStore {
    /// Create a store instance (call `initialize()` before use).
    pub fn new(options: GenerativeUiArtifactStoreOptions) -> Self {
        let ds_opts = DataStoreOptions::<Value> {
            max_bytes: Some(MAX_STORE_BYTES),
            file_mode: Some(0o600),
            normalize: Some(Arc::new(|val: &Value| {
                parse_database(val).map_or_else(empty_database_value, |d| d.to_value())
            })),
            is_safe: Some(Arc::new(|val: &Value| parse_database(val).is_some())),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            ..Default::default()
        };
        let data = DataStore::new(GENERATIVE_UI_ARTIFACT_FILE, empty_database_value(), options.root, ds_opts);
        Self {
            data: Mutex::new(data),
            clock: options.clock,
            inner: Mutex::new(Inner { initialized: false, unavailable_reason: None }),
        }
    }

    fn lock_data(&self) -> MutexGuard<'_, DataStore<Value>> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Load and validate the durable backing file; fails closed on corrupt or unsupported files.
    pub fn initialize(&self) -> Result<(), GenerativeUiStoreError> {
        {
            let inner = self.lock_inner();
            if inner.initialized {
                return Ok(());
            }
        }
        let reason = {
            let data = self.lock_data();
            let _ = data.load()?;
            if data.loaded_from_corrupt_file()? {
                Some("Generative UI artifact staging is unreadable.".to_owned())
            } else if data.loaded_from_unsafe_file()? {
                Some("Generative UI artifact staging has an unsupported shape.".to_owned())
            } else {
                None
            }
        };
        let mut inner = self.lock_inner();
        inner.unavailable_reason = reason;
        inner.initialized = true;
        Ok(())
    }

    fn require_initialized(&self) -> Result<(), GenerativeUiStoreError> {
        if !self.lock_inner().initialized {
            return Err(err_msg("Generative UI artifact staging is not initialized."));
        }
        Ok(())
    }

    fn require_available(&self) -> Result<(), GenerativeUiStoreError> {
        let inner = self.lock_inner();
        if !inner.initialized {
            return Err(err_msg("Generative UI artifact staging is not initialized."));
        }
        if let Some(reason) = &inner.unavailable_reason {
            return Err(err_msg(reason.clone()));
        }
        Ok(())
    }

    /// `availability()`.
    pub fn availability(&self) -> Result<StoreAvailability, GenerativeUiStoreError> {
        let inner = self.lock_inner();
        if !inner.initialized {
            return Err(err_msg("Generative UI artifact staging is not initialized."));
        }
        Ok(match &inner.unavailable_reason {
            Some(reason) => StoreAvailability::Unavailable { reason: reason.clone() },
            None => StoreAvailability::Available,
        })
    }

    /// `stage(...)`.
    pub fn stage(&self, input: StageHtmlInput<'_>) -> Result<StageOutcome, GenerativeUiStoreError> {
        self.require_available()?;
        let staged = StagedHtmlArtifact {
            chat_id: input.chat_id.to_owned(),
            generation_id: input.generation_id.to_owned(),
            model: input.model.map(str::to_owned),
            artifact: input.artifact,
            html: input.html.to_owned(),
            committed: false,
            staged_at: self.clock.now_ms() as f64,
        };
        let parsed = parse_record(&staged.to_value())
            .ok_or_else(|| err_msg("Invalid generative-ui artifact staging payload."))?;
        validate_generative_ui_html(&parsed.html).map_err(err_msg)?;

        let mut outcome = StageOutcome::Inserted;
        let mut logic_err: Option<String> = None;
        self.lock_data().update(
            |val| {
                let mut db = parse_database(val).unwrap_or(Database { revision: 0, records: Vec::new() });
                let id = &parsed.artifact.media_id;
                if let Some(idx) = db.records.iter().position(|r| &r.artifact.media_id == id) {
                    let existing = &db.records[idx];
                    if existing.chat_id == parsed.chat_id
                        && existing.generation_id == parsed.generation_id
                        && existing.artifact.title == parsed.artifact.title
                        && !existing.committed
                    {
                        db.records[idx] = parsed.clone();
                        db.revision += 1;
                        outcome = StageOutcome::Replaced;
                        *val = db.to_value();
                        return Ok(());
                    }
                    if existing.chat_id == parsed.chat_id
                        && existing.generation_id == parsed.generation_id
                        && existing.html == parsed.html
                        && existing.artifact == parsed.artifact
                    {
                        outcome = StageOutcome::Existing;
                        return Ok(());
                    }
                    logic_err = Some("Generative UI artifact identity was reused.".to_owned());
                    return Ok(());
                }
                if db.records.iter().filter(|r| !r.committed).count() >= MAX_UNCOMMITTED_ARTIFACTS {
                    logic_err = Some("Generative UI artifact staging is at capacity.".to_owned());
                    return Ok(());
                }
                if db.records.len() >= MAX_STORE_RECORDS {
                    logic_err = Some("Generative UI artifact storage is at capacity.".to_owned());
                    return Ok(());
                }
                let chat_records: Vec<&StagedHtmlArtifact> =
                    db.records.iter().filter(|r| r.chat_id == parsed.chat_id).collect();
                if chat_records.len() >= MAX_HTML_ARTIFACTS_PER_CHAT {
                    logic_err = Some("This chat has reached its HTML artifact limit.".to_owned());
                    return Ok(());
                }
                let chat_bytes: u64 =
                    chat_records.iter().map(|r| r.artifact.size).fold(parsed.artifact.size, u64::saturating_add);
                if chat_bytes > MAX_HTML_ARTIFACT_BYTES_PER_CHAT as u64 {
                    logic_err = Some("Generative UI artifact staging reached this chat's storage limit.".to_owned());
                    return Ok(());
                }
                db.records.push(parsed.clone());
                db.revision += 1;
                outcome = StageOutcome::Inserted;
                *val = db.to_value();
                Ok(())
            },
            &|| true,
            None,
        )?;
        if let Some(err) = logic_err {
            return Err(err_msg(err));
        }
        Ok(outcome)
    }

    /// `commit(chatId, mediaIds)`.
    pub fn commit(&self, chat_id: &str, media_ids: &[&str]) -> Result<(), GenerativeUiStoreError> {
        self.require_available()?;
        if !bounded_identity(chat_id) || media_ids.iter().any(|id| !bounded_identity(id)) {
            return Err(err_msg("Invalid generative-ui artifact commit identity."));
        }
        if media_ids.is_empty() {
            return Ok(());
        }
        let ids: HashSet<&str> = media_ids.iter().copied().collect();
        self.lock_data().update(
            |val| {
                let mut db = parse_database(val).unwrap_or(Database { revision: 0, records: Vec::new() });
                let mut changed = false;
                for rec in &mut db.records {
                    if rec.chat_id == chat_id && ids.contains(rec.artifact.media_id.as_str()) && !rec.committed {
                        rec.committed = true;
                        changed = true;
                    }
                }
                if changed {
                    db.revision += 1;
                    *val = db.to_value();
                }
                Ok(())
            },
            &|| true,
            None,
        )?;
        Ok(())
    }

    /// `htmlFor(chatId, mediaId)`.
    pub fn html_for(&self, chat_id: &str, media_id: &str) -> Result<Option<String>, GenerativeUiStoreError> {
        self.require_available()?;
        if !bounded_identity(chat_id) || !bounded_identity(media_id) {
            return Ok(None);
        }
        let loaded = self.lock_data().load()?;
        let db = parse_database(&loaded).unwrap_or(Database { revision: 0, records: Vec::new() });
        Ok(db.records.into_iter().find(|r| r.chat_id == chat_id && r.artifact.media_id == media_id).map(|r| r.html))
    }

    /// `artifactFor(chatId, mediaId)`.
    pub fn artifact_for(
        &self,
        chat_id: &str,
        media_id: &str,
    ) -> Result<Option<ChatHtmlArtifact>, GenerativeUiStoreError> {
        self.require_available()?;
        if !bounded_identity(chat_id) || !bounded_identity(media_id) {
            return Ok(None);
        }
        let loaded = self.lock_data().load()?;
        let db = parse_database(&loaded).unwrap_or(Database { revision: 0, records: Vec::new() });
        Ok(db.records.into_iter().find(|r| r.chat_id == chat_id && r.artifact.media_id == media_id).map(|r| r.artifact))
    }

    /// `pending()`.
    pub fn pending(&self) -> Result<Vec<StagedHtmlArtifact>, GenerativeUiStoreError> {
        self.require_available()?;
        let loaded = self.lock_data().load()?;
        let db = parse_database(&loaded).unwrap_or(Database { revision: 0, records: Vec::new() });
        Ok(db.records.into_iter().filter(|r| !r.committed).collect())
    }

    /// `hasPending(chatId)`.
    pub fn has_pending(&self, chat_id: &str) -> Result<bool, GenerativeUiStoreError> {
        self.require_initialized()?;
        if !bounded_identity(chat_id) {
            return Err(err_msg("Invalid generative-ui artifact chat identity."));
        }
        if self.lock_inner().unavailable_reason.is_some() {
            return Ok(true);
        }
        Ok(self.pending()?.iter().any(|r| r.chat_id == chat_id))
    }

    /// `deleteChat(chatId)`.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), GenerativeUiStoreError> {
        self.require_available()?;
        if !bounded_identity(chat_id) {
            return Ok(());
        }
        self.lock_data().update(
            |val| {
                let mut db = parse_database(val).unwrap_or(Database { revision: 0, records: Vec::new() });
                let before = db.records.len();
                db.records.retain(|r| r.chat_id != chat_id);
                if db.records.len() != before {
                    db.revision += 1;
                    *val = db.to_value();
                }
                Ok(())
            },
            &|| true,
            None,
        )?;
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
        self.require_available()?;
        if !bounded_identity(source_chat_id) || !bounded_identity(target_chat_id) {
            return Err(err_msg("Invalid generative-ui artifact copy identity."));
        }
        let wanted: HashSet<&str> = media_ids.iter().copied().filter(|id| bounded_identity(id)).collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let now_ms = self.clock.now_ms() as f64;
        let mut copies = Vec::new();
        let mut logic_err: Option<String> = None;
        self.lock_data().update(
            |val| {
                let mut db = parse_database(val).unwrap_or(Database { revision: 0, records: Vec::new() });
                let source: Vec<StagedHtmlArtifact> = db
                    .records
                    .iter()
                    .filter(|r| {
                        r.chat_id == source_chat_id && r.committed && wanted.contains(r.artifact.media_id.as_str())
                    })
                    .cloned()
                    .collect();
                if source.len() != wanted.len() {
                    logic_err = Some("Some HTML artifacts could not be copied.".to_owned());
                    return Ok(());
                }
                if !committed
                    && db.records.iter().filter(|r| !r.committed).count() + source.len() > MAX_UNCOMMITTED_ARTIFACTS
                {
                    logic_err = Some("Too many HTML artifacts are awaiting recovery.".to_owned());
                    return Ok(());
                }
                if db.records.len() + source.len() > MAX_STORE_RECORDS {
                    logic_err = Some("Generative UI artifact storage is at capacity.".to_owned());
                    return Ok(());
                }
                let target_records: Vec<&StagedHtmlArtifact> =
                    db.records.iter().filter(|r| r.chat_id == target_chat_id).collect();
                if target_records.len() + source.len() > MAX_HTML_ARTIFACTS_PER_CHAT {
                    logic_err = Some("This chat has reached its HTML artifact limit.".to_owned());
                    return Ok(());
                }
                let target_bytes: u64 = target_records.iter().map(|r| r.artifact.size).sum();
                let copy_bytes: u64 = source.iter().map(|r| r.artifact.size).sum();
                if target_bytes.saturating_add(copy_bytes) > MAX_HTML_ARTIFACT_BYTES_PER_CHAT as u64 {
                    logic_err = Some("Generative UI artifact staging reached this chat's storage limit.".to_owned());
                    return Ok(());
                }
                for rec in source {
                    let media_id = remapped_html_artifact_media_id(target_chat_id, &rec.artifact.media_id);
                    let artifact = ChatHtmlArtifact { media_id, ..rec.artifact };
                    db.records.push(StagedHtmlArtifact {
                        chat_id: target_chat_id.to_owned(),
                        generation_id: if committed { rec.generation_id } else { copy_generation_id(source_chat_id) },
                        model: rec.model,
                        artifact: artifact.clone(),
                        html: rec.html,
                        committed,
                        staged_at: now_ms,
                    });
                    copies.push(artifact);
                }
                if !copies.is_empty() {
                    db.revision += 1;
                    *val = db.to_value();
                }
                Ok(())
            },
            &|| true,
            None,
        )?;
        if let Some(err) = logic_err {
            return Err(err_msg(err));
        }
        Ok(copies)
    }

    /// `reconcilePersisted(chat)`.
    pub fn reconcile_persisted(&self, chat: &RecoveryChat) -> Result<(), GenerativeUiStoreError> {
        self.require_available()?;
        if !bounded_identity(&chat.id) {
            return Ok(());
        }
        let persisted_ids: HashSet<&str> =
            chat.messages.iter().flat_map(|m| m.html_artifacts.iter().map(|a| a.media_id.as_str())).collect();
        if persisted_ids.is_empty() {
            return Ok(());
        }
        let to_commit: Vec<String> = self
            .pending()?
            .into_iter()
            .filter(|r| r.chat_id == chat.id && persisted_ids.contains(r.artifact.media_id.as_str()))
            .map(|r| r.artifact.media_id)
            .collect();
        if to_commit.is_empty() {
            return Ok(());
        }
        let refs: Vec<&str> = to_commit.iter().map(String::as_str).collect();
        self.commit(&chat.id, &refs)
    }

    /// `recover(chats, append)`.
    pub fn recover<F>(&self, chats: &[RecoveryChat], mut append: F) -> Result<(), GenerativeUiStoreError>
    where
        F: FnMut(RecoveredHtmlMessage) -> Result<(), String>,
    {
        self.require_available()?;
        let chat_by_id: HashMap<&str, &RecoveryChat> = chats.iter().map(|c| (c.id.as_str(), c)).collect();
        let records = self.pending()?;
        let mut by_chat: indexmap::IndexMap<String, Vec<StagedHtmlArtifact>> = indexmap::IndexMap::new();
        for rec in records {
            by_chat.entry(rec.chat_id.clone()).or_default().push(rec);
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
                let remaining: Vec<StagedHtmlArtifact> =
                    self.pending()?.into_iter().filter(|r| r.chat_id == chat_id).collect();
                if remaining.is_empty() {
                    return Ok(());
                }
                let persisted_count: usize =
                    chat.messages.iter().filter(|m| m.role == "assistant").map(|m| m.html_artifacts.len()).sum();
                let persisted_bytes: u64 = chat
                    .messages
                    .iter()
                    .filter(|m| m.role == "assistant")
                    .flat_map(|m| m.html_artifacts.iter())
                    .map(|a| a.size)
                    .sum();
                let recovery_bytes: u64 = remaining.iter().map(|r| r.artifact.size).sum();
                if persisted_bytes.saturating_add(recovery_bytes) > MAX_HTML_ARTIFACT_BYTES_PER_CHAT as u64
                    || persisted_count + remaining.len() > MAX_HTML_ARTIFACTS_PER_CHAT
                {
                    return Err(err_msg(format!("Recovered HTML artifacts would exceed chat {chat_id}'s limits.")));
                }
                let mut by_gen: indexmap::IndexMap<String, Vec<StagedHtmlArtifact>> = indexmap::IndexMap::new();
                for rec in remaining {
                    by_gen.entry(rec.generation_id.clone()).or_default().push(rec);
                }
                let mut generations: Vec<Vec<StagedHtmlArtifact>> = by_gen.into_values().collect();
                generations.sort_by(|a, b| {
                    let min_a = a.iter().map(|r| r.staged_at).fold(f64::INFINITY, f64::min);
                    let min_b = b.iter().map(|r| r.staged_at).fold(f64::INFINITY, f64::min);
                    min_a.total_cmp(&min_b)
                });
                for generation in generations {
                    let created_at = generation.iter().map(|r| r.staged_at).fold(f64::INFINITY, f64::min);
                    let model = generation.first().and_then(|r| r.model.clone());
                    let html_artifacts: Vec<ChatHtmlArtifact> = generation.iter().map(|r| r.artifact.clone()).collect();
                    let media_ids: Vec<String> = html_artifacts.iter().map(|a| a.media_id.clone()).collect();
                    append(RecoveredHtmlMessage { chat_id: chat_id.clone(), html_artifacts, created_at, model })
                        .map_err(err_msg)?;
                    let refs: Vec<&str> = media_ids.iter().map(String::as_str).collect();
                    self.commit(&chat_id, &refs)?;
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
