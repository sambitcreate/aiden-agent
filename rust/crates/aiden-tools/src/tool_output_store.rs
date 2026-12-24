//! port-of: main/services/tool-output-store.test.ts

//! Retained tool output (`main/services/tool-output-store.ts`).
//!
//! Private bounded text snapshots: `tool-output-spills-v2.json` lists them and each text is a file
//! in `tool-output-spills-blobs/`. `tool-output-spills.json` is the older list with the texts
//! inline; it is still read and trimmed, and never gets new rows, so an older app can read it.
//!
//! A handle carries no authority on its own: a read must match the chat, the caller's scope hash,
//! one of the tool names allowed for this generation, and the seven-day retention window.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, IdSource, RandomIds};
use aiden_fs::read::read_regular_file;
use aiden_fs::sha256::sha256_hex;
use aiden_fs::store::{DataStore, DataStoreOptions, PublicationReceipt, PublicationState, RootResolver};
use aiden_fs::{BlobFolder, StoreError};
use aiden_json::Value;
use serde::{Deserialize, Serialize};

/// `MAX_STORED_TOOL_OUTPUT_CHARS`.
pub const MAX_STORED_TOOL_OUTPUT_CHARS: usize = 2_000_000;
/// `MAX_TOTAL_CHARS`.
pub const MAX_TOTAL_CHARS: usize = 4_000_000;
/// `MAX_RECORDS`.
pub const MAX_RECORDS: usize = 64;
/// `RETENTION_MS`.
pub const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// The older list, with the texts inline.
pub const LEGACY_TOOL_OUTPUT_FILE: &str = "tool-output-spills.json";
/// The list of retained outputs.
pub const TOOL_OUTPUT_FILE: &str = "tool-output-spills-v2.json";
const MAX_INDEX_BYTES: u64 = 32_000_000;
/// The most UTF-8 bytes a text of [`MAX_STORED_TOOL_OUTPUT_CHARS`] UTF-16 units can take.
const MAX_BLOB_BYTES: u64 = 3 * MAX_STORED_TOOL_OUTPUT_CHARS as u64;
const CREDENTIAL_MAX_BYTES: u64 = 4_000_000;

/// Errors from the retained-output store. Messages match the TS errors.
#[derive(Debug, thiserror::Error)]
pub enum ToolOutputError {
    /// A refusal with the TS message.
    #[error("{0}")]
    Message(&'static str),
    /// A refusal whose message is computed (`Error(text)` from a tool result).
    #[error("{0}")]
    Detail(String),
    /// A durable-store failure.
    #[error(transparent)]
    Store(#[from] aiden_fs::StoreError),
    /// A guarded-read failure.
    #[error(transparent)]
    Read(#[from] aiden_fs::ReadError),
}

impl ToolOutputError {
    /// The stored-output unusable message (`/unavailable/`).
    pub fn unavailable() -> Self {
        Self::Message("This output is unavailable or its access has changed.")
    }
}

/// `toolOutputScope(value)`: SHA-256 of `JSON.stringify(value)`.
pub fn tool_output_scope(value: &Value) -> String {
    sha256_hex(aiden_json::to_string(value).as_bytes())
}

/// `toolOutputScope` for a plain string value.
pub fn tool_output_scope_str(value: &str) -> String {
    tool_output_scope(&Value::from(value))
}

fn is_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_handle(value: &str) -> bool {
    aiden_fs::store::is_lower_uuid_v4(value)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `units` UTF-16 code units of `text` (a cut inside a surrogate pair drops it).
fn utf16_head(text: &str, units: usize) -> &str {
    let mut count = 0usize;
    for (offset, ch) in text.char_indices() {
        let next = count + ch.len_utf16();
        if next > units {
            return &text[..offset];
        }
        count = next;
    }
    text
}

/// The window `[start, end)` in UTF-16 code units, as a string.
fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units.drain(start..end).collect::<Vec<_>>())
}

/// One retained output, as listed in `tool-output-spills-v2.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetainedRow {
    handle: String,
    chat: String,
    scope: String,
    /// The tool that made the output.
    pub tool: String,
    /// The text's length in UTF-16 units.
    pub length: usize,
    created_at: i64,
}

/// A row of `tool-output-spills.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InlineRow {
    handle: String,
    chat: String,
    scope: String,
    tool: String,
    text: String,
    created_at: i64,
}

impl InlineRow {
    fn listed(&self) -> RetainedRow {
        RetainedRow {
            handle: self.handle.clone(),
            chat: self.chat.clone(),
            scope: self.scope.clone(),
            tool: self.tool.clone(),
            length: utf16_len(&self.text),
            created_at: self.created_at,
        }
    }
}

impl RetainedRow {
    fn is_valid(&self) -> bool {
        is_handle(&self.handle)
            && is_hash(&self.chat)
            && is_hash(&self.scope)
            && utf16_len(&self.tool) <= 160
            && self.length <= MAX_STORED_TOOL_OUTPUT_CHARS
            && self.created_at >= 0
    }

    fn is_live(&self, now: i64) -> bool {
        self.created_at > now - RETENTION_MS && self.created_at <= now
    }
}

/// The rows `parse` can read, in order, up to the record and total length limits.
fn bounded_rows<T>(value: &Value, parse: impl Fn(&Value) -> Option<(T, RetainedRow)>) -> Vec<T> {
    let Some(rows) = value.as_array().filter(|rows| rows.len() <= MAX_RECORDS) else { return Vec::new() };
    let mut total = 0usize;
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for (row, listed) in rows.iter().filter_map(parse) {
        if !listed.is_valid() || total + listed.length > MAX_TOTAL_CHARS || !seen.insert(listed.handle) {
            continue;
        }
        total += listed.length;
        kept.push(row);
    }
    kept
}

fn inline_rows(value: &Value) -> Vec<InlineRow> {
    bounded_rows(value, |entry| {
        let row: InlineRow = aiden_json::from_value_ref(entry).ok()?;
        let listed = row.listed();
        Some((row, listed))
    })
}

fn listed_rows(value: &Value) -> Vec<RetainedRow> {
    bounded_rows(value, |entry| {
        let row: RetainedRow = entry.get("text").is_none().then(|| aiden_json::from_value_ref(entry).ok())??;
        Some((row.clone(), row))
    })
}

/// `toolOutputCredentialFingerprint(root)`: ciphertext-only evidence; any update invalidates.
pub fn tool_output_credential_fingerprint(root: &Path) -> Result<Vec<String>, ToolOutputError> {
    let mut out = Vec::new();
    for filename in ["provider-keys.json", "mcp-oauth.json", "pi-provider-credentials.json"] {
        match read_regular_file(&root.join(filename), Some(CREDENTIAL_MAX_BYTES), None) {
            Ok(bytes) => out.push(sha256_hex(&bytes)),
            Err(aiden_fs::ReadError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                out.push("absent".to_owned());
            }
            Err(_) => return Err(ToolOutputError::Message("Tool output credential authority is unavailable.")),
        }
    }
    Ok(out)
}

/// What one process knows about the lists beyond their files.
#[derive(Default)]
struct Session {
    /// Whether rows an interim app version put in the older list were moved.
    moved_interim_rows: bool,
    /// Handles whose row may or may not have reached the disk. Their text is kept until a restart
    /// reads the list again.
    uncertain: HashSet<String>,
}

/// The retained outputs of one profile.
pub struct ToolOutputStore {
    legacy: DataStore<Vec<InlineRow>>,
    index: DataStore<Vec<RetainedRow>>,
    /// Held for every operation, so a sweep never meets a text that is not listed yet.
    session: Mutex<Session>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ids: Arc<dyn IdSource>,
}

impl ToolOutputStore {
    /// `new ToolOutputStore(root, now, filename)`. `filename` names the older list; the list in use
    /// and the folder of texts are named after it.
    pub fn new(
        root: RootResolver,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        filename: Option<&str>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        let filename = filename.unwrap_or(LEGACY_TOOL_OUTPUT_FILE);
        let stem = filename.strip_suffix(".json").unwrap_or(filename);
        let legacy = DataStoreOptions::<Vec<InlineRow>> {
            file_mode: Some(0o600),
            max_bytes: Some(MAX_INDEX_BYTES),
            compact: true,
            normalize: Some(Arc::new(inline_rows)),
            ..Default::default()
        };
        let index = DataStoreOptions::<Vec<RetainedRow>> {
            file_mode: Some(0o600),
            max_bytes: Some(MAX_INDEX_BYTES),
            compact: true,
            normalize: Some(Arc::new(listed_rows)),
            ..Default::default()
        };
        Self {
            legacy: DataStore::new(filename, Vec::new(), root.clone(), legacy),
            index: DataStore::new(format!("{stem}-v2.json"), Vec::new(), root, index),
            session: Mutex::default(),
            now,
            ids,
        }
    }

    /// A store rooted at a fixed directory with the real clock and random ids.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::new(
            Arc::new(move || root.clone()),
            Arc::new(|| aiden_core::SystemClock::new().now_ms()),
            None,
            Arc::new(RandomIds),
        )
    }

    fn now(&self) -> i64 {
        (self.now)()
    }

    fn blobs(&self) -> Result<BlobFolder, ToolOutputError> {
        BlobFolder::beside(&self.legacy.path()?, "txt", is_handle).map_err(|error| match error {
            StoreError::UnsafeStorage(_) => ToolOutputError::Message("Tool output storage directory is invalid."),
            error => error.into(),
        })
    }

    fn session(&self) -> Result<MutexGuard<'_, Session>, ToolOutputError> {
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        if !session.moved_interim_rows {
            self.move_interim_rows()?;
            session.moved_interim_rows = true;
        }
        Ok(session)
    }

    /// An interim app version put rows without their text in the older list. Move them to the new
    /// one, dropping the oldest if they do not all fit, before the older list is read or written.
    fn move_interim_rows(&self) -> Result<(), ToolOutputError> {
        let Ok(bytes) = read_regular_file(&self.legacy.path()?, Some(MAX_INDEX_BYTES), None) else { return Ok(()) };
        let Some(stored) = aiden_fs::decode_utf8(&bytes).ok().and_then(|text| aiden_json::parse(text).ok()) else {
            return Ok(());
        };
        let interim = listed_rows(&stored);
        if interim.is_empty() {
            return Ok(());
        }
        self.index.mutate(|rows| {
            for row in interim {
                if rows.iter().all(|listed| listed.handle != row.handle) {
                    rows.push(row);
                }
            }
            rows.sort_by_key(|row| row.created_at);
            let mut total: usize = rows.iter().map(|row| row.length).sum();
            while rows.len() > MAX_RECORDS || total > MAX_TOTAL_CHARS {
                total -= rows.remove(0).length;
            }
            Ok(())
        })?;
        // Loading already left the moved rows out.
        self.legacy.mutate(|_| Ok(()))?;
        Ok(())
    }

    /// `put(chatId, scope, tool, text, isCurrent)`: retain text and return its handle.
    pub fn put(
        &self,
        chat_id: &str,
        scope: &str,
        tool: &str,
        text: &str,
        is_current: &dyn Fn() -> bool,
    ) -> Result<String, ToolOutputError> {
        let length = utf16_len(text);
        if !is_hash(scope) || tool.is_empty() || utf16_len(tool) > 160 || length > MAX_STORED_TOOL_OUTPUT_CHARS {
            return Err(ToolOutputError::Message("Tool output cannot be retained."));
        }
        if !is_current() {
            return Err(StoreError::NotCurrent.into());
        }
        let mut session = self.session()?;
        let blobs = self.blobs()?;
        let handle = self.ids.uuid();
        let now = self.now();
        let row = RetainedRow {
            handle: handle.clone(),
            chat: tool_output_scope_str(chat_id),
            scope: scope.to_owned(),
            tool: tool.to_owned(),
            length,
            created_at: now,
        };
        let mut receipt = PublicationReceipt::default();
        let listed = blobs.create(&handle, text.as_bytes()).and_then(|()| {
            let inline: Vec<RetainedRow> = self.legacy.load_shared()?.iter().map(InlineRow::listed).collect();
            self.index.update(
                |rows| {
                    let mut inline: Vec<_> = inline.into_iter().filter(|row| row.is_live(now)).collect();
                    rows.retain(|row| row.is_live(now));
                    let mut total: usize = inline.iter().chain(rows.iter()).map(|row| row.length).sum();
                    while inline.len() + rows.len() >= MAX_RECORDS || total + length > MAX_TOTAL_CHARS {
                        let oldest = match (inline.first(), rows.first()) {
                            (Some(old), Some(new)) if old.created_at > new.created_at => rows.remove(0),
                            (Some(_), _) => inline.remove(0),
                            (None, Some(_)) => rows.remove(0),
                            (None, None) => break,
                        };
                        total -= oldest.length;
                    }
                    rows.push(row);
                    Ok(inline.into_iter().map(|row| row.handle).collect::<HashSet<_>>())
                },
                is_current,
                Some(&mut receipt),
            )
        });
        if receipt.state == PublicationState::Uncertain {
            session.uncertain.insert(handle.clone());
        }
        let result =
            listed.map_err(ToolOutputError::from).and_then(|kept| self.keep_inline(|row| kept.contains(&row.handle)));
        self.sweep(&session, &blobs);
        result.map(|()| handle)
    }

    /// `read(chatId, scope, tools, handle, offset, length)`.
    pub fn read(
        &self,
        chat_id: &str,
        scope: &str,
        tools: &HashSet<String>,
        handle: &str,
        offset: usize,
        length: usize,
    ) -> Result<String, ToolOutputError> {
        if !is_handle(handle) || !(1..=8_000).contains(&length) {
            return Err(ToolOutputError::Message("Invalid output window."));
        }
        let _session = self.session()?;
        let now = self.now();
        let chat = tool_output_scope_str(chat_id);
        let allowed =
            |row: &RetainedRow| row.chat == chat && row.scope == scope && tools.contains(&row.tool) && row.is_live(now);
        let listed = self.index.load_shared()?.iter().find(|row| row.handle == handle).cloned();
        let text = match listed {
            Some(row) => {
                if !allowed(&row) {
                    return Err(ToolOutputError::unavailable());
                }
                let bytes = self.blobs()?.read(handle, MAX_BLOB_BYTES).map_err(|_| ToolOutputError::unavailable())?;
                String::from_utf8(bytes)
                    .ok()
                    .filter(|text| utf16_len(text) == row.length)
                    .ok_or_else(ToolOutputError::unavailable)?
            }
            None => self
                .legacy
                .load_shared()?
                .iter()
                .find(|row| row.handle == handle && allowed(&row.listed()))
                .map(|row| row.text.clone())
                .ok_or_else(ToolOutputError::unavailable)?,
        };
        let total = utf16_len(&text);
        if offset > total {
            return Err(ToolOutputError::Message("Output offset exceeds retained text."));
        }
        let end = (offset + length).min(total);
        Ok(format!("Retained output characters {offset}–{end} of {total}:\n{}", utf16_slice(&text, offset, end)))
    }

    /// `deleteByChat(chatId)`.
    pub fn delete_by_chat(&self, chat_id: &str) -> Result<(), ToolOutputError> {
        let chat = tool_output_scope_str(chat_id);
        self.keep(|row| row.chat != chat)
    }

    /// `reconcileChats(validChatIds)`.
    pub fn reconcile_chats(&self, valid_chat_ids: &HashSet<String>) -> Result<(), ToolOutputError> {
        let valid: HashSet<String> = valid_chat_ids.iter().map(|id| tool_output_scope_str(id)).collect();
        self.keep(|row| valid.contains(&row.chat))
    }

    /// `pruneExpired()`.
    pub fn prune_expired(&self) -> Result<(), ToolOutputError> {
        self.keep(|_| true)
    }

    /// Keep the unexpired rows `keep` accepts in both lists, and only the texts still listed.
    fn keep(&self, keep: impl Fn(&RetainedRow) -> bool) -> Result<(), ToolOutputError> {
        let session = self.session()?;
        let blobs = self.blobs()?;
        let now = self.now();
        let keep = |row: &RetainedRow| row.is_live(now) && keep(row);
        if !self.index.load_shared()?.iter().all(keep) {
            self.index.mutate(|rows| {
                rows.retain(keep);
                Ok(())
            })?;
        }
        self.keep_inline(keep)?;
        self.sweep(&session, &blobs);
        Ok(())
    }

    fn keep_inline(&self, keep: impl Fn(&RetainedRow) -> bool) -> Result<(), ToolOutputError> {
        if !self.legacy.load_shared()?.iter().all(|row| keep(&row.listed())) {
            self.legacy.mutate(|rows| {
                rows.retain(|row| keep(&row.listed()));
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Delete the texts nothing lists, including one a crash left before its row was written.
    fn sweep(&self, session: &Session, blobs: &BlobFolder) {
        // A list that cannot be read says nothing about which texts are in use.
        if let Ok(rows) = self.index.load_shared()
            && self.index.loaded_from_corrupt_file().is_ok_and(|corrupt| !corrupt)
        {
            let listed: HashSet<&str> = rows.iter().map(|row| row.handle.as_str()).collect();
            blobs.sweep(|handle| listed.contains(handle) || session.uncertain.contains(handle));
        }
    }

    /// Every retained output, for callers that inspect usage.
    pub fn rows(&self) -> Result<Vec<RetainedRow>, ToolOutputError> {
        let _session = self.session()?;
        let inline = self.legacy.load_shared()?;
        Ok(inline.iter().map(InlineRow::listed).chain(self.index.load_shared()?.iter().cloned()).collect())
    }
}

/// The first `units` UTF-16 units of `text`, for callers storing a bounded copy.
pub fn head_chars(text: &str, units: usize) -> &str {
    utf16_head(text, units)
}
