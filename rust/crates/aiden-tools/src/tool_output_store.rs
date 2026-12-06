//! port-of: main/services/tool-output-store.test.ts

//! Retained tool output (`main/services/tool-output-store.ts`).
//!
//! Private bounded text snapshots in `tool-output-spills.json`. A handle carries no authority on
//! its own: a read must match the chat, the caller's scope hash, one of the tool names allowed for
//! this generation, and the seven-day retention window.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::{Clock, IdSource, RandomIds};
use aiden_fs::read::read_regular_file;
use aiden_fs::sha256::sha256_hex;
use aiden_fs::store::{DataStore, DataStoreOptions, RootResolver};
use aiden_json::Value;

/// `MAX_STORED_TOOL_OUTPUT_CHARS`.
pub const MAX_STORED_TOOL_OUTPUT_CHARS: usize = 2_000_000;
/// `MAX_TOTAL_CHARS`.
pub const MAX_TOTAL_CHARS: usize = 4_000_000;
/// `MAX_RECORDS`.
pub const MAX_RECORDS: usize = 64;
/// `RETENTION_MS`.
pub const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// The default spill file name.
pub const TOOL_OUTPUT_FILE: &str = "tool-output-spills.json";
const MAX_RECORD_BYTES: usize = 32_000_000;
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

fn text_of<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

fn number_of(value: &Value, key: &str) -> Option<f64> {
    match value.get(key) {
        Some(Value::Number(n)) => Some(*n),
        _ => None,
    }
}

fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

fn row_of(entry: &Value) -> Option<StoredRow> {
    let handle = text_of(entry, "handle")?.to_owned();
    let chat = text_of(entry, "chat")?.to_owned();
    let scope = text_of(entry, "scope")?.to_owned();
    let tool = text_of(entry, "tool")?.to_owned();
    let text = text_of(entry, "text")?.to_owned();
    let created_at = number_of(entry, "createdAt")?;
    if !is_handle(&handle)
        || !is_hash(&chat)
        || !is_hash(&scope)
        || tool.is_empty()
        || utf16_len(&tool) > 160
        || utf16_len(&text) > MAX_STORED_TOOL_OUTPUT_CHARS
        || !is_safe_integer(created_at)
        || created_at < 0.0
    {
        return None;
    }
    Some(StoredRow { handle, chat, scope, tool, text, created_at: created_at as i64 })
}

struct StoredRow {
    handle: String,
    chat: String,
    scope: String,
    tool: String,
    text: String,
    created_at: i64,
}

impl StoredRow {
    fn to_value(&self) -> Value {
        aiden_json::json!({
            "handle": self.handle,
            "chat": self.chat,
            "scope": self.scope,
            "tool": self.tool,
            "text": self.text,
            "createdAt": self.created_at,
        })
    }
}

/// `normalize(value)`: valid rows in order, bounded by record count and total characters.
pub fn normalize_rows(value: &Value) -> Vec<Value> {
    let Some(rows) = value.as_array() else { return Vec::new() };
    if rows.len() > MAX_RECORDS {
        return Vec::new();
    }
    let mut total = 0usize;
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for entry in rows {
        let Some(row) = row_of(entry) else { continue };
        if seen.contains(&row.handle) {
            continue;
        }
        total += utf16_len(&row.text);
        if total > MAX_TOTAL_CHARS {
            continue;
        }
        seen.insert(row.handle.clone());
        kept.push(row.to_value());
    }
    kept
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

/// A handle plus the clock and id seams (tests seed both).
pub struct ToolOutputStore {
    data: DataStore<Value>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ids: Arc<dyn IdSource>,
}

impl ToolOutputStore {
    /// `new ToolOutputStore(root, now, filename)`.
    pub fn new(
        root: RootResolver,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        filename: Option<&str>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        let options = DataStoreOptions::<Value> {
            file_mode: Some(0o600),
            max_bytes: Some(MAX_RECORD_BYTES as u64),
            normalize: Some(Arc::new(|value: &Value| Value::Array(normalize_rows(value)))),
            ..Default::default()
        };
        Self {
            data: DataStore::new(filename.unwrap_or(TOOL_OUTPUT_FILE), Value::Array(Vec::new()), root, options),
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

    /// The spill file's path.
    pub fn path(&self) -> Result<PathBuf, ToolOutputError> {
        Ok(self.data.path()?)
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
        if !is_hash(scope) || tool.is_empty() || utf16_len(tool) > 160 || utf16_len(text) > MAX_STORED_TOOL_OUTPUT_CHARS
        {
            return Err(ToolOutputError::Message("Tool output cannot be retained."));
        }
        let handle = self.ids.uuid();
        let row = StoredRow {
            handle: handle.clone(),
            chat: tool_output_scope_str(chat_id),
            scope: scope.to_owned(),
            tool: tool.to_owned(),
            text: text.to_owned(),
            created_at: self.now(),
        };
        let now = self.now();
        self.data.update(
            move |rows| {
                let mut retained: Vec<StoredRow> = rows
                    .as_array()
                    .map(|entries| entries.iter().filter_map(row_of).collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|item| item.created_at > now - RETENTION_MS && item.created_at <= now)
                    .collect();
                let mut total: usize = retained.iter().map(|item| utf16_len(&item.text)).sum();
                while retained.len() >= MAX_RECORDS || total + utf16_len(&row.text) > MAX_TOTAL_CHARS {
                    let Some(dropped) = retained.first() else { break };
                    total -= utf16_len(&dropped.text);
                    retained.remove(0);
                }
                retained.push(row);
                *rows = Value::Array(retained.iter().map(StoredRow::to_value).collect());
                Ok::<_, aiden_fs::StoreError>(())
            },
            is_current,
            None,
        )?;
        Ok(handle)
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
        let now = self.now();
        let chat = tool_output_scope_str(chat_id);
        let rows = self.data.load()?;
        let row = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(row_of)
            .find(|item| {
                item.handle == handle
                    && item.chat == chat
                    && item.scope == scope
                    && tools.contains(&item.tool)
                    && item.created_at > now - RETENTION_MS
                    && item.created_at <= now
            })
            .ok_or_else(ToolOutputError::unavailable)?;
        let total = utf16_len(&row.text);
        if offset > total {
            return Err(ToolOutputError::Message("Output offset exceeds retained text."));
        }
        let end = (offset + length).min(total);
        Ok(format!("Retained output characters {offset}–{end} of {total}:\n{}", utf16_slice(&row.text, offset, end)))
    }

    /// `deleteByChat(chatId)`.
    pub fn delete_by_chat(&self, chat_id: &str) -> Result<(), ToolOutputError> {
        let chat = tool_output_scope_str(chat_id);
        let now = self.now();
        self.data.mutate(move |rows| {
            let kept: Vec<Value> = rows
                .as_array()
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|entry| {
                            text_of(entry, "chat") != Some(chat.as_str())
                                && number_of(entry, "createdAt")
                                    .is_some_and(|created| created > (now - RETENTION_MS) as f64)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            *rows = Value::Array(kept);
            Ok::<_, aiden_fs::StoreError>(())
        })?;
        Ok(())
    }

    /// `reconcileChats(validChatIds)`.
    pub fn reconcile_chats(&self, valid_chat_ids: &HashSet<String>) -> Result<(), ToolOutputError> {
        let valid: HashSet<String> = valid_chat_ids.iter().map(|id| tool_output_scope_str(id)).collect();
        let now = self.now();
        self.data.mutate(move |rows| {
            let kept: Vec<Value> = rows
                .as_array()
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|entry| {
                            text_of(entry, "chat").is_some_and(|chat| valid.contains(chat))
                                && number_of(entry, "createdAt")
                                    .is_some_and(|created| created > (now - RETENTION_MS) as f64)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            *rows = Value::Array(kept);
            Ok::<_, aiden_fs::StoreError>(())
        })?;
        Ok(())
    }

    /// `pruneExpired()`.
    pub fn prune_expired(&self) -> Result<(), ToolOutputError> {
        let now = self.now();
        self.data.mutate(move |rows| {
            let kept: Vec<Value> = rows
                .as_array()
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|entry| {
                            number_of(entry, "createdAt")
                                .is_some_and(|created| created > (now - RETENTION_MS) as f64 && created <= now as f64)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            *rows = Value::Array(kept);
            Ok::<_, aiden_fs::StoreError>(())
        })?;
        Ok(())
    }

    /// The retained rows (`JSON.parse(file)`), for callers that inspect usage.
    pub fn rows(&self) -> Result<Value, ToolOutputError> {
        Ok(self.data.load()?)
    }
}

/// The first `units` UTF-16 units of `text`, for callers storing a bounded copy.
pub fn head_chars(text: &str, units: usize) -> &str {
    utf16_head(text, units)
}
