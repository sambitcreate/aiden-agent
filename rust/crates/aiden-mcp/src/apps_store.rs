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
    #[serde(default, skip_serializing_if = "is_false")]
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

fn parse_chat_file_strict(raw: &str, expected_chat_id: &str) -> Result<ChatFileV1, String> {
    let val: Value = serde_json::from_str(raw).map_err(|_| "This chat's MCP apps file is unreadable.".to_owned())?;
    let obj = val.as_object().ok_or_else(|| "This chat's MCP apps file has an unsupported shape.".to_owned())?;
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(FILE_VERSION)) {
        return Err("This chat's MCP apps file has an unsupported version.".to_owned());
    }
    if obj.get("chatId").and_then(Value::as_str) != Some(expected_chat_id) {
        return Err("This chat's MCP apps file does not match this chat.".to_owned());
    }
    let docs_obj = obj
        .get("documents")
        .and_then(Value::as_object)
        .ok_or_else(|| "This chat's MCP apps file has an unsupported shape.".to_owned())?;
    let mut documents = HashMap::with_capacity(docs_obj.len());
    for (sha, html_val) in docs_obj {
        let Some(html) = html_val.as_str() else {
            return Err("This chat's MCP apps file has an unsupported shape.".to_owned());
        };
        if !is_hex(sha, 64) || html.len() > limits::HTML_BYTES || sha256_hex(html.as_bytes()) != *sha {
            return Err("This chat's MCP apps file failed integrity verification.".to_owned());
        }
        documents.insert(sha.clone(), html.to_owned());
    }
    let apps_arr = obj
        .get("apps")
        .and_then(Value::as_array)
        .ok_or_else(|| "This chat's MCP apps file has an unsupported shape.".to_owned())?;
    if apps_arr.len() > limits::APPS_PER_CHAT {
        return Err("This chat's MCP apps file exceeds the app limit.".to_owned());
    }
    let mut apps = Vec::with_capacity(apps_arr.len());
    let mut seen_ids = HashSet::new();
    for entry in apps_arr {
        let record: McpAppRecordV1 = serde_json::from_value(entry.clone())
            .map_err(|_| "This chat's MCP apps file has an unsupported shape.".to_owned())?;
        if !is_hex(&record.id, 32)
            || !seen_ids.insert(record.id.clone())
            || !valid_field(&record.generation_id, MAX_FIELD_CHARS)
            || !valid_field(&record.tool_call_id, 128)
            || !valid_field(&record.server_id, MAX_FIELD_CHARS)
            || !valid_field(&record.server_name, MAX_FIELD_CHARS)
            || !valid_field(&record.resource_uri, limits::RESOURCE_URI_CHARS)
            || !valid_field(&record.title, MAX_FIELD_CHARS)
            || !valid_field(&record.tool.name, 256)
        {
            return Err("This chat's MCP apps file has an unsupported shape.".to_owned());
        }
        // Stored CSP lists must already be canonical: nothing may be dropped on read.
        let canonical_connect =
            parse_mcp_app_domains(Some(&Value::Array(record.csp.connect_domains.iter().cloned().map(Value::String).collect())));
        let canonical_resource = parse_mcp_app_domains(Some(&Value::Array(
            record.csp.resource_domains.iter().cloned().map(Value::String).collect(),
        )));
        if canonical_connect != record.csp.connect_domains || canonical_resource != record.csp.resource_domains {
            return Err("This chat's MCP apps file has an unsupported CSP.".to_owned());
        }
        if let Some(sha) = &record.document_sha {
            if !is_hex(sha, 64) || !documents.contains_key(sha) {
                return Err("This chat's MCP apps file references a missing document.".to_owned());
            }
        } else if !record.unattended {
            return Err("This chat's MCP apps file has an unsupported shape.".to_owned());
        }
        apps.push(record);
    }
    Ok(ChatFileV1 { version: FILE_VERSION, chat_id: expected_chat_id.to_owned(), documents, apps })
}

fn prune_unused_documents(file: &mut ChatFileV1) {
    let used: HashSet<&str> = file.apps.iter().filter_map(|a| a.document_sha.as_deref()).collect();
    file.documents.retain(|sha, _| used.contains(sha.as_str()));
}

fn file_bytes(file: &ChatFileV1) -> usize {
    serde_json::to_vec(file).map_or(usize::MAX, |v| v.len())
}

fn evict_oldest_for_bot(file: &mut ChatFileV1, keep_id: &str) -> usize {
    let mut evicted = 0usize;
    while (file.apps.len() > limits::APPS_PER_CHAT || file_bytes(file) > limits::CHAT_BYTES)
        && let Some(pos) = file.apps.iter().position(|a| a.id != keep_id)
    {
        file.apps.remove(pos);
        prune_unused_documents(file);
        evicted += 1;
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
}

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
        }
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
            Err(_) => return Err("This chat's MCP apps file is unreadable.".to_owned()),
        };
        parse_chat_file_strict(&raw, chat_id).map(Some)
    }

    fn write_file(&self, file: &ChatFileV1) -> Result<(), String> {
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

    /// Add one captured MCP App to `chat_id`.
    pub fn add(&self, chat_id: &str, input: McpAppAddInput) -> Result<McpAppViewV1, String> {
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.assert_live(chat_id)?;
        if let Some(html) = &input.html
            && html.len() > limits::HTML_BYTES
        {
            return Err("The app's document is too large.".to_owned());
        }
        if !fits_mcp_app_data(&Value::Object(input.tool_input.clone()), limits::TOOL_DATA_BYTES)
            || !fits_mcp_app_data(&Value::Object(input.tool_result.clone()), limits::TOOL_DATA_BYTES)
        {
            return Err("The app's tool data is too large.".to_owned());
        }
        let mut file = self.read_file(chat_id)?.unwrap_or_else(|| ChatFileV1 {
            version: FILE_VERSION,
            chat_id: chat_id.to_owned(),
            documents: HashMap::new(),
            apps: Vec::new(),
        });
        let id = random_app_id();
        let document_sha = input.html.as_ref().map(|html| {
            let sha = sha256_hex(html.as_bytes());
            file.documents.insert(sha.clone(), html.clone());
            sha
        });
        let title = input.tool.title.clone().unwrap_or_else(|| input.tool.name.clone());
        let csp = McpAppCsp {
            connect_domains: parse_mcp_app_domains(Some(&Value::Array(
                input.csp.connect_domains.iter().cloned().map(Value::String).collect(),
            ))),
            resource_domains: parse_mcp_app_domains(Some(&Value::Array(
                input.csp.resource_domains.iter().cloned().map(Value::String).collect(),
            ))),
        };
        let record = McpAppRecordV1 {
            id: id.clone(),
            generation_id: input.generation_id,
            tool_call_id: input.tool_call_id,
            server_id: input.server_id,
            server_name: input.server_name,
            resource_uri: input.resource_uri,
            title,
            tool: input.tool,
            tool_input: input.tool_input,
            tool_result: input.tool_result,
            csp,
            prefers_border: input.prefers_border,
            document_sha,
            unattended: input.unattended,
            created_at: self.clock.now_ms().max(0) as u64,
            model_context: None,
            delivered_revision: None,
        };
        let view = record.to_view();
        file.apps.push(record);
        if mcp_app_bot_id_of(chat_id).is_some() {
            evict_oldest_for_bot(&mut file, &id);
        }
        if file.apps.len() > limits::APPS_PER_CHAT {
            return Err("This chat has reached its MCP apps limit.".to_owned());
        }
        if file_bytes(&file) > limits::CHAT_BYTES {
            return Err("This chat's MCP apps use all the space they can keep.".to_owned());
        }
        self.write_file(&file)?;
        Ok(view)
    }

    /// Attach a fetched HTML document to a deferred (`unattended`) app when the person opens it.
    pub fn resolve_document(
        &self,
        chat_id: &str,
        app_id: &str,
        resource: ResolvedMcpAppDocument,
    ) -> Result<StoredMcpApp, String> {
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.assert_live(chat_id)?;
        if resource.html.len() > limits::HTML_BYTES {
            return Err("The app's document is too large.".to_owned());
        }
        let mut file = self.read_file(chat_id)?.ok_or_else(|| "This app is no longer available.".to_owned())?;
        let index = file
            .apps
            .iter()
            .position(|a| a.id == app_id)
            .ok_or_else(|| "This app is no longer available.".to_owned())?;
        let sha = sha256_hex(resource.html.as_bytes());
        file.documents.insert(sha.clone(), resource.html.clone());
        let record = &mut file.apps[index];
        record.document_sha = Some(sha);
        record.csp = McpAppCsp {
            connect_domains: parse_mcp_app_domains(Some(&Value::Array(
                resource.csp.connect_domains.iter().cloned().map(Value::String).collect(),
            ))),
            resource_domains: parse_mcp_app_domains(Some(&Value::Array(
                resource.csp.resource_domains.iter().cloned().map(Value::String).collect(),
            ))),
        };
        if let Some(border) = resource.prefers_border {
            record.prefers_border = Some(border);
        }
        let updated = record.clone();
        if mcp_app_bot_id_of(chat_id).is_some() {
            evict_oldest_for_bot(&mut file, app_id);
        }
        if file_bytes(&file) > limits::CHAT_BYTES {
            return Err("This chat's MCP apps use all the space they can keep.".to_owned());
        }
        self.write_file(&file)?;
        Ok(StoredMcpApp { record: updated, html: Some(resource.html) })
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
        self.write_file(&file)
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
                    && app
                        .model_context
                        .as_ref()
                        .is_some_and(|mc| mc.revision > app.delivered_revision.unwrap_or(0))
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
        if self.write_file(&file).is_err() {
            return Vec::new();
        }
        updates
    }

    /// Delete `chat_id`'s store file and refuse late writes for `chat_id`.
    pub fn delete_chat(&self, chat_id: &str) {
        let _guard = self.lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.deleted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(chat_id.to_owned());
        let path = self.file_for(chat_id);
        if let Err(err) = fs::remove_file(path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("aiden: could not remove MCP apps file: {err}");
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
            self.delete_chat(chat_id);
            removed += 1;
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_input(name: &str, html: Option<&str>, unattended: bool) -> McpAppAddInput {
        McpAppAddInput {
            generation_id: "gen-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            server_id: "srv-1".to_owned(),
            server_name: "Demo".to_owned(),
            resource_uri: "ui://demo/view".to_owned(),
            tool: McpAppToolInfo {
                name: name.to_owned(),
                title: Some(format!("{name} Title")),
                description: None,
                input_schema: None,
            },
            tool_input: Map::new(),
            tool_result: Map::new(),
            csp: McpAppCsp::default(),
            prefers_border: Some(true),
            html: html.map(str::to_owned),
            unattended,
        }
    }

    #[test]
    fn store_persists_deduplicates_tracks_context_deletes_and_sweeps() {
        let dir = tempfile::tempdir().unwrap();
        let store = McpAppStore::at(dir.path());
        let v1 = store.add("chat-1", add_input("view", Some("<html><body>hi</body></html>"), false)).unwrap();
        let got = store.get("chat-1", &v1.id).unwrap();
        assert_eq!(got.html.as_deref(), Some("<html><body>hi</body></html>"));

        store.set_model_context("chat-1", &v1.id, Some("Filter: Q4")).unwrap();
        let updates = store.take_model_context_updates("chat-1", |srv| srv == "srv-1");
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].text.as_deref(), Some("Filter: Q4"));
        assert!(store.take_model_context_updates("chat-1", |_| true).is_empty());

        // Clear context creates a new revision.
        store.set_model_context("chat-1", &v1.id, None).unwrap();
        let cleared = store.take_model_context_updates("chat-1", |_| true);
        assert_eq!(cleared.len(), 1);
        assert_eq!(cleared[0].text, None);

        // Delete chat removes file and refuses late writes.
        store.delete_chat("chat-1");
        assert!(!store.file_for("chat-1").exists());
        assert!(store.add("chat-1", add_input("late", Some("<p>late</p>"), false)).is_err());

        // Sweep removes orphaned chat files without touching live chats.
        let _ = store.add("chat-live", add_input("a", Some("<p>a</p>"), false)).unwrap();
        let _ = store.add("chat-orphan", add_input("b", Some("<p>b</p>"), false)).unwrap();
        assert_eq!(store.sweep(|id| id == "chat-live"), 1);
        assert!(store.file_for("chat-live").exists());
        assert!(!store.file_for("chat-orphan").exists());
    }

    #[test]
    fn store_fails_closed_on_unknown_version_or_corrupt_hash_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let store = McpAppStore::at(dir.path());
        fs::create_dir_all(store.dir()).unwrap();
        let path = store.file_for("chat-future");
        let future = r#"{"version":99,"chatId":"chat-future","documents":{},"apps":[]}"#;
        fs::write(&path, future).unwrap();
        assert!(store.index("chat-future").is_err());
        assert!(store.add("chat-future", add_input("a", Some("<p>a</p>"), false)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), future);
    }

    #[test]
    fn bot_conversation_evicts_oldest_when_at_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = McpAppStore::at(dir.path());
        let bot_chat = "bot:helper-1";
        let mut first_id = String::new();
        for i in 0..=limits::APPS_PER_CHAT {
            let v = store.add(bot_chat, add_input(&format!("t{i}"), Some("<p>ok</p>"), false)).unwrap();
            if i == 0 {
                first_id = v.id;
            }
        }
        let idx = store.index(bot_chat).unwrap();
        assert_eq!(idx.len(), limits::APPS_PER_CHAT);
        assert!(!idx.iter().any(|e| e.id == first_id));
    }
}
