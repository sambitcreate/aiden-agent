//! Durable per-chat storage for MCP Apps (`main/services/mcp-apps-store.ts`).
//!
//! One owner-only JSON file per chat (`userData/mcp-apps/<sha256(chatId)>.json`, mode `0600` in
//! `0700` dir) holds each app's placement, server/tool metadata, tool input/result, latest model
//! context revision, and deduplicated HTML documents keyed by SHA-256.
//!
//! Strict fail-closed parsing: an unknown version, unexpected shape, or document hash mismatch
//! makes that chat's apps unavailable and is NEVER overwritten, so a newer build's file survives.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_fs::sha256::sha256_hex;
use aiden_fs::{WriteAtomic, write_file_atomic};
use aiden_shared::mcp_apps::{
    McpAppCsp, McpAppIndexEntryV1, McpAppToolInfo, McpAppViewV1, fits_mcp_app_data, limits, mcp_app_bot_id_of,
    parse_mcp_app_domains,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const FILE_VERSION: u32 = 1;
const MAX_FIELD_CHARS: usize = 512;
/// `McpAppStoreUnavailableError`: a file this build can't read is never shown or overwritten.
const UNAVAILABLE: &str =
    "This chat's MCP app storage could not be read. Delete the chat to discard it before apps can render here again.";
const APPS_FULL: &str = "This chat already shows the most MCP apps it can keep.";
const SPACE_FULL: &str = "This chat's MCP apps use all the space they can keep.";
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Stored model context update and monotonic revision (`McpAppModelContext`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppModelContext {
    /// Latest text (empty string represents cleared context).
    pub text: String,
    /// Monotonic revision counter.
    pub revision: u64,
}

/// One persisted app record (`McpAppRecordV1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppRecordV1 {
    /// 32-hex app id.
    pub id: String,
    /// Owning generation id.
    pub generation_id: String,
    /// Public tool-call id.
    pub tool_call_id: String,
    /// Connector id.
    pub server_id: String,
    /// Connector display name.
    pub server_name: String,
    /// `ui://` resource URI.
    pub resource_uri: String,
    /// App title.
    pub title: String,
    /// Tool metadata.
    pub tool: McpAppToolInfo,
    /// Tool arguments handed to the app.
    pub tool_input: Map<String, Value>,
    /// Tool result handed to the app.
    pub tool_result: Map<String, Value>,
    /// Sanitized CSP domains.
    pub csp: McpAppCsp,
    /// Optional border preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefers_border: Option<bool>,
    /// SHA-256 of the stored HTML document (`None` while deferred on an unattended turn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_sha: Option<String>,
    /// True if taken during an unattended turn (never mounts automatically).
    #[serde(default, skip_serializing_if = "is_false", deserialize_with = "only_true")]
    pub unattended: bool,
    /// Creation timestamp (epoch ms).
    pub created_at: u64,
    /// Latest model context written by the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_context: Option<McpAppModelContext>,
    /// Model-context revision last delivered to the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_revision: Option<u64>,
}

/// A stored `unattended` is `true` or absent.
fn only_true<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    match bool::deserialize(deserializer)? {
        true => Ok(true),
        false => Err(serde::de::Error::custom("unattended is only ever true")),
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl McpAppRecordV1 {
    /// Project to the renderer's persisted view (`mcpAppView`).
    pub fn to_view(&self) -> McpAppViewV1 {
        McpAppViewV1 {
            id: self.id.clone(),
            generation_id: self.generation_id.clone(),
            tool_call_id: self.tool_call_id.clone(),
            server_name: self.server_name.clone(),
            title: self.title.clone(),
            unattended: self.unattended,
            tool: self.tool.clone(),
            tool_input: self.tool_input.clone(),
            tool_result: self.tool_result.clone(),
            csp: self.csp.clone(),
            prefers_border: self.prefers_border,
        }
    }

    /// Project to the lightweight index entry.
    pub fn to_index_entry(&self) -> McpAppIndexEntryV1 {
        McpAppIndexEntryV1 {
            id: self.id.clone(),
            generation_id: self.generation_id.clone(),
            tool_call_id: self.tool_call_id.clone(),
            server_name: self.server_name.clone(),
            title: self.title.clone(),
            unattended: self.unattended,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatFileV1 {
    version: u32,
    chat_id: String,
    documents: HashMap<String, String>,
    apps: Vec<McpAppRecordV1>,
}

/// Input to [`McpAppStore::add`] (`McpAppAddInput`).
#[derive(Debug, Clone)]
pub struct McpAppAddInput {
    /// Owning generation id.
    pub generation_id: String,
    /// Public tool-call id.
    pub tool_call_id: String,
    /// Connector id.
    pub server_id: String,
    /// Connector display name.
    pub server_name: String,
    /// `ui://` resource URI.
    pub resource_uri: String,
    /// Tool metadata.
    pub tool: McpAppToolInfo,
    /// Tool arguments handed to the app.
    pub tool_input: Map<String, Value>,
    /// Tool result handed to the app.
    pub tool_result: Map<String, Value>,
    /// Sanitized CSP domains.
    pub csp: McpAppCsp,
    /// Optional border preference.
    pub prefers_border: Option<bool>,
    /// App HTML document (`None` for deferred unattended capture).
    pub html: Option<String>,
    /// True if captured during an unattended turn.
    pub unattended: bool,
}

/// Model context update returned by [`McpAppStore::take_model_context_updates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAppContextUpdate {
    /// Connector display name.
    pub server_name: String,
    /// App title.
    pub title: String,
    /// `None` means the app cleared its context.
    pub text: Option<String>,
}

/// Resolved app record plus optional stored HTML.
#[derive(Debug, Clone)]
pub struct StoredMcpApp {
    /// Persisted app record.
    pub record: McpAppRecordV1,
    /// Stored HTML document (`None` until resolved for an unattended app).
    pub html: Option<String>,
}

/// Resolved document payload for [`McpAppStore::resolve_document`].
#[derive(Debug, Clone)]
pub struct ResolvedMcpAppDocument {
    /// HTML document.
    pub html: String,
    /// Sanitized CSP.
    pub csp: McpAppCsp,
    /// Optional border preference.
    pub prefers_border: Option<bool>,
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_field(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.encode_utf16().count() <= limit
}

/// `parseMcpAppChatFile`: the whole file, or nothing when its version or any part of its shape is
/// not this build's.
fn parse_chat_file(raw: &str, chat_id: &str) -> Option<ChatFileV1> {
    let file: ChatFileV1 = serde_json::from_str(raw).ok()?;
    let sound = file.version == FILE_VERSION
        && file.chat_id == chat_id
        && file.apps.len() <= limits::APPS_PER_CHAT
        && file.documents.iter().all(|(sha, html)| is_hex(sha, 64) && sha256_hex(html.as_bytes()) == *sha)
        && file.apps.iter().all(|app| sound_record(app, &file.documents));
    sound.then_some(file)
}

/// `parseRecord`: whether a record is one this build writes.
fn sound_record(record: &McpAppRecordV1, documents: &HashMap<String, String>) -> bool {
    let canonical = |domains: &Vec<String>| canonical_domains(domains) == *domains;
    let short =
        |text: &Option<String>, limit: usize| text.as_ref().is_none_or(|text| text.encode_utf16().count() <= limit);
    is_hex(&record.id, 32)
        && valid_field(&record.generation_id, MAX_FIELD_CHARS)
        && valid_field(&record.tool_call_id, 128)
        && valid_field(&record.server_id, MAX_FIELD_CHARS)
        && valid_field(&record.server_name, 256)
        && valid_field(&record.title, 256)
        && valid_field(&record.resource_uri, limits::RESOURCE_URI_CHARS)
        && record.resource_uri.starts_with("ui://")
        && valid_field(&record.tool.name, 256)
        && short(&record.tool.title, 1024)
        && short(&record.tool.description, 4096)
        // A stored list is already canonical: nothing may be dropped on read.
        && canonical(&record.csp.connect_domains)
        && canonical(&record.csp.resource_domains)
        && record.document_sha.as_ref().map_or(record.unattended, |sha| documents.contains_key(sha))
        && record.created_at <= MAX_SAFE_INTEGER
        && record.delivered_revision.is_none_or(|revision| revision <= MAX_SAFE_INTEGER)
        && record.model_context.as_ref().is_none_or(|context| {
            context.text.len() <= limits::MODEL_CONTEXT_BYTES && context.revision <= MAX_SAFE_INTEGER
        })
}

fn canonical_domains(domains: &[String]) -> Vec<String> {
    parse_mcp_app_domains(Some(&Value::Array(domains.iter().cloned().map(Value::String).collect())))
}

fn canonical_csp(csp: &McpAppCsp) -> McpAppCsp {
    McpAppCsp {
        connect_domains: canonical_domains(&csp.connect_domains),
        resource_domains: canonical_domains(&csp.resource_domains),
    }
}

/// `value.slice(0, 256) || fallback`.
fn stored_name(value: &str, fallback: &str) -> String {
    let mut units = 0;
    let kept: String = value
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 256
        })
        .collect();
    if kept.is_empty() { fallback.to_owned() } else { kept }
}

fn prune_unused_documents(file: &mut ChatFileV1) {
    let used: HashSet<&str> = file.apps.iter().filter_map(|a| a.document_sha.as_deref()).collect();
    file.documents.retain(|sha, _| used.contains(sha.as_str()));
}

fn file_bytes(file: &ChatFileV1) -> usize {
    serde_json::to_vec(file).map_or(usize::MAX, |v| v.len())
}

/// `evictOldest`: drops the oldest apps (never `keep_id`) and the documents only they used until the
/// file fits its app count and size. Returns how many went.
fn evict_oldest(file: &mut ChatFileV1, keep_id: &str) -> usize {
    let mut evicted = 0usize;
    prune_unused_documents(file);
    while file.apps.len() > limits::APPS_PER_CHAT || (file.apps.len() > 1 && file_bytes(file) > limits::CHAT_BYTES) {
        let candidates = file.apps.iter().enumerate().filter(|(_, app)| app.id != keep_id);
        let Some((oldest, _)) = candidates.min_by_key(|(_, app)| app.created_at) else { break };
        file.apps.remove(oldest);
        evicted += 1;
        prune_unused_documents(file);
    }
    evicted
}

fn random_app_id() -> String {
    let bytes = uuid::Uuid::new_v4().as_bytes().to_owned();
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Durable per-chat MCP Apps store (`createMcpAppStore`).
pub struct McpAppStore {
    root: PathBuf,
    /// Deleted chat ids refused for late writes in this run.
    deleted: Mutex<HashSet<String>>,
    /// Serializes per-chat file mutations.
    lock: Mutex<()>,
    clock: Arc<dyn aiden_core::Clock>,
    on_evict: Option<EvictionReport>,
}

/// `onEvict`: a Bot's conversation dropped this many of its oldest apps to keep a new one.
pub type EvictionReport = Box<dyn Fn(&str, usize) + Send + Sync>;

impl McpAppStore {
    /// Open a store under `<user_data>/mcp-apps`.
    pub fn at(user_data: impl Into<PathBuf>) -> Self {
        Self::with_clock(user_data, Arc::new(aiden_core::SystemClock::new()))
    }

    /// Open a store with a custom clock (for deterministic tests).
    pub fn with_clock(user_data: impl Into<PathBuf>, clock: Arc<dyn aiden_core::Clock>) -> Self {
        Self {
            root: user_data.into().join("mcp-apps"),
            deleted: Mutex::new(HashSet::new()),
            lock: Mutex::new(()),
            clock,
            on_evict: None,
        }
    }

    /// Reports every eviction to `report`.
    #[must_use]
    pub fn on_evict(mut self, report: EvictionReport) -> Self {
        self.on_evict = Some(report);
        self
    }

    /// Directory holding `<sha256(chatId)>.json` files.
    pub fn dir(&self) -> &Path {
        &self.root
    }

    /// File path for `chat_id` (`<root>/<sha256(chatId)>.json`).
    pub fn file_for(&self, chat_id: &str) -> PathBuf {
        self.root.join(format!("{}.json", sha256_hex(chat_id.as_bytes())))
    }

    fn assert_live(&self, chat_id: &str) -> Result<(), String> {
        if self.deleted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(chat_id) {
            return Err("This chat was deleted.".to_owned());
        }
        Ok(())
    }

    fn read_file(&self, chat_id: &str) -> Result<Option<ChatFileV1>, String> {
        let path = self.file_for(chat_id);
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("This chat's MCP apps could not be read: {error}")),
        };
        parse_chat_file(&raw, chat_id).map(Some).ok_or_else(|| UNAVAILABLE.to_owned())
    }

    fn write_file(&self, file: &mut ChatFileV1) -> Result<(), String> {
        // Documents no app references any more are dropped with the write.
        prune_unused_documents(file);
        let path = self.file_for(&file.chat_id);
        let bytes = serde_json::to_vec(file).map_err(|e| e.to_string())?;
        write_file_atomic(
            &path,
            &bytes,
            WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() },
        )
        .map_err(|e| format!("Could not write MCP apps store: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("Could not secure mcp-apps directory: {e}"))?;
        }
        Ok(())
    }

    /// List lightweight index entries for `chat_id`. Returns `Ok(vec![])` if no file exists.
    pub fn index(&self, chat_id: &str) -> Result<Vec<McpAppIndexEntryV1>, String> {
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(file) = self.read_file(chat_id)? else { return Ok(Vec::new()) };
        Ok(file.apps.iter().map(McpAppRecordV1::to_index_entry).collect())
    }

    /// Read one app and its stored HTML (if already fetched).
    pub fn get(&self, chat_id: &str, app_id: &str) -> Result<StoredMcpApp, String> {
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = self.read_file(chat_id)?.ok_or_else(|| "This app is no longer available.".to_owned())?;
        let record = file
            .apps
            .into_iter()
            .find(|a| a.id == app_id)
            .ok_or_else(|| "This app is no longer available.".to_owned())?;
        let html = record.document_sha.as_ref().and_then(|sha| file.documents.get(sha).cloned());
        Ok(StoredMcpApp { record, html })
    }

    /// Stores a new app, or replaces the one already placed at the same tool call. A chat refuses
    /// more than it can keep; a Bot's conversation never ends, so it keeps its newest.
    pub fn add(&self, chat_id: &str, input: McpAppAddInput) -> Result<McpAppViewV1, String> {
        if !valid_field(chat_id, MAX_FIELD_CHARS) {
            return Err("Invalid chat id.".to_owned());
        }
        if !fits_mcp_app_data(&Value::Object(input.tool_input.clone()), limits::TOOL_DATA_BYTES)
            || !fits_mcp_app_data(&Value::Object(input.tool_result.clone()), limits::TOOL_DATA_BYTES)
        {
            return Err("The tool's data is too large for its app.".to_owned());
        }
        match &input.html {
            Some(html) if html.len() > limits::HTML_BYTES => {
                return Err("The app's document is too large.".to_owned());
            }
            None if !input.unattended => return Err("The app's document is missing.".to_owned()),
            _ => {}
        }
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.assert_live(chat_id)?;
        let mut file = self.read_file(chat_id)?.unwrap_or_else(|| ChatFileV1 {
            version: FILE_VERSION,
            chat_id: chat_id.to_owned(),
            documents: HashMap::new(),
            apps: Vec::new(),
        });
        let existing = file
            .apps
            .iter()
            .position(|app| app.generation_id == input.generation_id && app.tool_call_id == input.tool_call_id);
        let evicts = mcp_app_bot_id_of(chat_id).is_some();
        if !evicts && existing.is_none() && file.apps.len() >= limits::APPS_PER_CHAT {
            return Err(APPS_FULL.to_owned());
        }
        let document_sha = input.html.map(|html| {
            let sha = sha256_hex(html.as_bytes());
            file.documents.insert(sha.clone(), html);
            sha
        });
        let record = McpAppRecordV1 {
            id: random_app_id(),
            generation_id: input.generation_id,
            tool_call_id: input.tool_call_id,
            server_id: input.server_id,
            server_name: stored_name(&input.server_name, "MCP"),
            resource_uri: input.resource_uri,
            title: stored_name(input.tool.title.as_deref().unwrap_or(&input.tool.name), "App"),
            tool: input.tool,
            tool_input: input.tool_input,
            tool_result: input.tool_result,
            csp: canonical_csp(&input.csp),
            prefers_border: input.prefers_border,
            document_sha,
            unattended: input.unattended,
            created_at: self.clock.now_ms().max(0) as u64,
            model_context: None,
            delivered_revision: None,
        };
        if !sound_record(&record, &file.documents) {
            return Err("The app's metadata is not valid.".to_owned());
        }
        let (id, view) = (record.id.clone(), record.to_view());
        match existing {
            Some(index) => file.apps[index] = record,
            None => file.apps.push(record),
        }
        self.write_within_limits(file, evicts, &id)?;
        Ok(view)
    }

    /// Writes the changed file; a Bot's conversation first drops its oldest apps to fit it.
    fn write_within_limits(&self, mut file: ChatFileV1, evicts: bool, keep_id: &str) -> Result<(), String> {
        let evicted = if evicts { evict_oldest(&mut file, keep_id) } else { 0 };
        if file.apps.len() > limits::APPS_PER_CHAT {
            return Err(APPS_FULL.to_owned());
        }
        if file_bytes(&file) > limits::CHAT_BYTES {
            return Err(SPACE_FULL.to_owned());
        }
        self.write_file(&mut file)?;
        if evicted > 0
            && let Some(report) = &self.on_evict
        {
            report(&file.chat_id, evicted);
        }
        Ok(())
    }

    /// Keeps the document an app taken while nobody watched read on its first open. An app that
    /// already has one keeps it.
    pub fn resolve_document(
        &self,
        chat_id: &str,
        app_id: &str,
        resource: ResolvedMcpAppDocument,
    ) -> Result<(McpAppRecordV1, String), String> {
        if resource.html.len() > limits::HTML_BYTES {
            return Err("The app's document is too large.".to_owned());
        }
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.assert_live(chat_id)?;
        let mut file = self.read_file(chat_id)?.ok_or_else(|| "This app is no longer available.".to_owned())?;
        let record = file
            .apps
            .iter_mut()
            .find(|app| app.id == app_id)
            .ok_or_else(|| "This app is no longer available.".to_owned())?;
        if let Some(html) = record.document_sha.as_ref().and_then(|sha| file.documents.get(sha)) {
            return Ok((record.clone(), html.clone()));
        }
        let sha = sha256_hex(resource.html.as_bytes());
        record.document_sha = Some(sha.clone());
        record.csp = canonical_csp(&resource.csp);
        record.prefers_border = resource.prefers_border.or(record.prefers_border);
        let updated = record.clone();
        file.documents.insert(sha, resource.html.clone());
        self.write_within_limits(file, mcp_app_bot_id_of(chat_id).is_some(), app_id)?;
        Ok((updated, resource.html))
    }

    /// Replace what one app tells the model (`None` clears it). Unchanged text is not a new revision.
    pub fn set_model_context(&self, chat_id: &str, app_id: &str, text: Option<&str>) -> Result<(), String> {
        if let Some(t) = text
            && t.len() > limits::MODEL_CONTEXT_BYTES
        {
            return Err("The app's model context is too large.".to_owned());
        }
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.assert_live(chat_id)?;
        let mut file = self.read_file(chat_id)?.ok_or_else(|| "This app is no longer available.".to_owned())?;
        let app = file
            .apps
            .iter_mut()
            .find(|a| a.id == app_id)
            .ok_or_else(|| "This app is no longer available.".to_owned())?;
        let current_text = app.model_context.as_ref().and_then(|c| (!c.text.is_empty()).then_some(c.text.as_str()));
        let next_text = text.filter(|t| !t.is_empty());
        if current_text == next_text {
            return Ok(());
        }
        let revision = app.model_context.as_ref().map_or(0, |c| c.revision) + 1;
        app.model_context = Some(McpAppModelContext { text: next_text.unwrap_or_default().to_owned(), revision });
        self.write_file(&mut file)
    }

    /// Take undelivered model context updates (newest first, within the 32 KiB turn budget) from
    /// servers still admitted for `chat_id`, marking delivered revisions.
    pub fn take_model_context_updates<F>(&self, chat_id: &str, admitted: F) -> Vec<McpAppContextUpdate>
    where
        F: Fn(&str) -> bool,
    {
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(Some(mut file)) = self.read_file(chat_id) else { return Vec::new() };
        let mut pending: Vec<usize> = file
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| {
                admitted(&app.server_id)
                    && app.model_context.as_ref().is_some_and(|mc| mc.revision > app.delivered_revision.unwrap_or(0))
            })
            .map(|(idx, _)| idx)
            .collect();
        if pending.is_empty() {
            return Vec::new();
        }
        pending.sort_by(|&a, &b| file.apps[b].created_at.cmp(&file.apps[a].created_at));
        let mut updates = Vec::new();
        let mut told = Vec::new();
        let mut budget = limits::MODEL_CONTEXT_TURN_BYTES;
        for idx in pending {
            let app = &file.apps[idx];
            let Some(mc) = &app.model_context else { continue };
            let cost = mc.text.len().saturating_add(256);
            if cost > budget {
                continue;
            }
            budget -= cost;
            told.push((idx, mc.revision));
            updates.push(McpAppContextUpdate {
                server_name: app.server_name.clone(),
                title: app.title.clone(),
                text: (!mc.text.is_empty()).then(|| mc.text.clone()),
            });
        }
        if told.is_empty() {
            return Vec::new();
        }
        for (idx, rev) in told {
            file.apps[idx].delivered_revision = Some(rev);
        }
        if self.write_file(&mut file).is_err() {
            return Vec::new();
        }
        updates
    }

    /// Delete `chat_id`'s store file and refuse late writes for `chat_id`.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.deleted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(chat_id.to_owned());
        match fs::remove_file(self.file_for(chat_id)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("Could not remove this chat's apps: {error}"))
            }
            _ => Ok(()),
        }
    }

    /// Remove files whose chat no longer exists (`sweep`). Unreadable files are left untouched.
    pub fn sweep<F>(&self, chat_exists: F) -> usize
    where
        F: Fn(&str) -> bool,
    {
        let Ok(entries) = fs::read_dir(&self.root) else { return 0 };
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else { continue };
            let Some(stem) = name.strip_suffix(".json") else { continue };
            if !is_hex(stem, 64) {
                continue;
            }
            let Ok(raw) = fs::read_to_string(entry.path()) else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(&raw) else { continue };
            let Some(chat_id) = parsed.as_object().and_then(|o| o.get("chatId")).and_then(Value::as_str) else {
                continue;
            };
            if self.file_for(chat_id) != entry.path() {
                continue;
            }
            if chat_exists(chat_id) {
                continue;
            }
            if self.delete_chat(chat_id).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}
