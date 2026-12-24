//! `main/services/mcp-tool-catalog-cache-core.ts`: the persisted MCP tool catalog. A server's last
//! complete `tools/list` is kept for 30 days under a fingerprint of its connection, hidden tools and
//! OAuth grant, so a turn can offer its tools before (or without) a live connection and connect on
//! the first call. Nothing here connects to, starts or lists a server.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_fs::sha256::sha256_hex;
use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::bounded::{JsonCopyBounds, copy_bounded_json, utf8_size};
use aiden_json::{Object, Value};

use crate::credentials::mcp_credential_connection_snapshot;
use crate::inventory::{MCP_TOOL_INVENTORY_MAX_TOOLS, mcp_tool_input_schema_problem};
use crate::server::McpServer;

/// `MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION`.
pub const MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION: f64 = 1.0;
/// `MCP_TOOL_CATALOG_CACHE_FILENAME`.
pub const MCP_TOOL_CATALOG_CACHE_FILENAME: &str = "mcp-tool-catalog-cache.json";
/// `MCP_TOOL_CATALOG_TTL_MS`: 30 days.
pub const MCP_TOOL_CATALOG_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// `MCP_TOOL_CATALOG_REFRESH_MS`: an unchanged catalog is rewritten at most once a day.
pub const MCP_TOOL_CATALOG_REFRESH_MS: i64 = 24 * 60 * 60 * 1000;
/// `MCP_TOOL_CATALOG_MAX_ENTRIES`.
pub const MCP_TOOL_CATALOG_MAX_ENTRIES: usize = 128;
/// `MCP_TOOL_CATALOG_MAX_ENTRY_BYTES`.
pub const MCP_TOOL_CATALOG_MAX_ENTRY_BYTES: usize = 2 * 1024 * 1024;
/// `MCP_TOOL_CATALOG_MAX_FILE_BYTES`.
pub const MCP_TOOL_CATALOG_MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

const MAX_SERVER_ID_CHARS: usize = 256;
const MAX_TOOL_NAME_CHARS: usize = 512;
const MAX_TOOL_TITLE_CHARS: usize = 2_048;
const MAX_TOOL_DESCRIPTION_CHARS: usize = 16_384;
const MAX_TOOL_JSON_FIELD_BYTES: i64 = 256 * 1024;
/// `MCP_INSTRUCTION_LIMITS.instructionBytes`.
const MAX_INSTRUCTION_BYTES: usize = 8_192;

/// `McpToolCatalogEntry`: one server's last complete listing.
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolCatalogEntry {
    /// [`mcp_tool_catalog_fingerprint`] of the server that listed it.
    pub fingerprint: String,
    /// When the listing was read (epoch ms).
    pub updated_at: i64,
    /// Sanitized `tools/list` entries, in server order.
    pub tools: Vec<Value>,
    /// The server declared the resources capability.
    pub resources: bool,
    /// The server's initialize instructions.
    pub instructions: Option<String>,
}

impl McpToolCatalogEntry {
    fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("fingerprint", Value::from(self.fingerprint.as_str()));
        object.insert("updatedAt", Value::Number(self.updated_at as f64));
        object.insert("tools", Value::Array(self.tools.clone()));
        object.insert("resources", Value::Bool(self.resources));
        if let Some(instructions) = &self.instructions {
            object.insert("instructions", Value::from(instructions.as_str()));
        }
        Value::Object(object)
    }

    fn json_bytes(&self) -> usize {
        aiden_json::to_string(&self.to_value()).len()
    }

    /// `sameMcpToolCatalogContent`: everything but the time it was read.
    pub fn same_content(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
            && self.resources == other.resources
            && self.instructions == other.instructions
            && self.tools == other.tools
    }

    /// `isMcpToolCatalogEntryExpired`.
    pub fn is_expired(&self, now_ms: i64, ttl_ms: i64) -> bool {
        now_ms - self.updated_at > ttl_ms
    }
}

/// `isMcpServerCatalogCacheable`: provider-authenticated servers are never kept on disk or in memory.
pub fn is_mcp_server_catalog_cacheable(server: &McpServer) -> bool {
    server.auth_provider.is_none()
}

/// `mcpToolCatalogFingerprint`: the connection snapshot (secret values only as hashes), the hidden
/// tools and, for an OAuth server, the non-secret identity of the current grant. `None` when the
/// server is never cached or is signed out.
pub fn mcp_tool_catalog_fingerprint(server: &McpServer, oauth_marker: Option<&str>) -> Option<String> {
    if !is_mcp_server_catalog_cacheable(server) {
        return None;
    }
    let oauth_marker = oauth_marker.filter(|marker| !marker.is_empty());
    if server.oauth && oauth_marker.is_none() {
        return None;
    }
    let mut hidden: Vec<&str> = server.hidden_tools.iter().map(String::as_str).collect();
    hidden.sort_unstable();
    hidden.dedup();
    let mut payload = Object::new();
    payload.insert("connection", mcp_credential_connection_snapshot(server));
    if !hidden.is_empty() {
        payload.insert("hiddenTools", Value::Array(hidden.into_iter().map(Value::from).collect()));
    }
    if server.oauth
        && let Some(marker) = oauth_marker
    {
        payload.insert("oauth", Value::from(marker));
    }
    Some(sha256_hex(aiden_json::to_string(&Value::Object(payload)).as_bytes()))
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn bounded_field(value: &Value) -> Option<Value> {
    copy_bounded_json(
        value,
        &JsonCopyBounds { max_nodes: 10_000, max_depth: 24, max_size: MAX_TOOL_JSON_FIELD_BYTES, measure: utf8_size },
    )
}

fn bounded_text(tool: &Object, key: &str, maximum: usize) -> Option<Option<Value>> {
    match tool.get(key) {
        None => Some(None),
        Some(value) => value.as_str().filter(|text| utf16_len(text) <= maximum).map(|_| Some(value.clone())),
    }
}

fn sanitize_tool(value: &Value) -> Option<(String, Value)> {
    let tool = value.as_object()?;
    let name = tool.get("name")?.as_str()?;
    if name.is_empty() || utf16_len(name) > MAX_TOOL_NAME_CHARS {
        return None;
    }
    if mcp_tool_input_schema_problem(tool.get("inputSchema")).is_some() {
        return None;
    }
    let mut sanitized = Object::new();
    sanitized.insert("name", Value::from(name));
    sanitized.insert("inputSchema", bounded_field(tool.get("inputSchema")?)?);
    if let Some(title) = bounded_text(tool, "title", MAX_TOOL_TITLE_CHARS)? {
        sanitized.insert("title", title);
    }
    if let Some(description) = bounded_text(tool, "description", MAX_TOOL_DESCRIPTION_CHARS)? {
        sanitized.insert("description", description);
    }
    if let Some(schema) = tool.get("outputSchema") {
        if !schema.is_object() {
            return None;
        }
        sanitized.insert("outputSchema", bounded_field(schema)?);
    }
    for key in ["annotations", "execution", "_meta"] {
        if let Some(field) = tool.get(key) {
            sanitized.insert(key, bounded_field(field)?);
        }
    }
    Some((name.to_owned(), Value::Object(sanitized)))
}

/// `sanitizeMcpToolCatalogTools`: `None` when any tool is malformed, duplicated or over a bound, so a
/// dropped subset is never presented as a complete catalog.
pub fn sanitize_mcp_tool_catalog_tools(tools: &[Value]) -> Option<Vec<Value>> {
    if tools.len() > MCP_TOOL_INVENTORY_MAX_TOOLS {
        return None;
    }
    let mut seen = HashSet::new();
    tools
        .iter()
        .map(|raw| {
            let (name, tool) = sanitize_tool(raw)?;
            seen.insert(name).then_some(tool)
        })
        .collect()
}

fn valid_server_id(server_id: &str) -> bool {
    !server_id.is_empty() && utf16_len(server_id) <= MAX_SERVER_ID_CHARS && !server_id.contains('\0')
}

/// `sanitizeMcpToolCatalogEntry` for a listing just read (or one loaded from disk).
pub fn sanitize_mcp_tool_catalog_entry(entry: &McpToolCatalogEntry) -> Option<McpToolCatalogEntry> {
    let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    if entry.fingerprint.len() != 64 || !entry.fingerprint.bytes().all(hex) || entry.updated_at < 0 {
        return None;
    }
    let sanitized = McpToolCatalogEntry {
        fingerprint: entry.fingerprint.clone(),
        updated_at: entry.updated_at,
        tools: sanitize_mcp_tool_catalog_tools(&entry.tools)?,
        resources: entry.resources,
        instructions: entry
            .instructions
            .clone()
            .filter(|text| !text.trim().is_empty() && text.len() <= MAX_INSTRUCTION_BYTES),
    };
    (sanitized.json_bytes() <= MCP_TOOL_CATALOG_MAX_ENTRY_BYTES).then_some(sanitized)
}

fn parse_entry(value: &Value) -> Option<McpToolCatalogEntry> {
    let updated_at = value.get("updatedAt")?.as_f64().filter(|at| at.is_finite() && *at >= 0.0)?;
    let instructions = match value.get("instructions") {
        None => None,
        Some(text) => Some(text.as_str()?.to_owned()),
    };
    sanitize_mcp_tool_catalog_entry(&McpToolCatalogEntry {
        fingerprint: value.get("fingerprint")?.as_str()?.to_owned(),
        updated_at: updated_at.floor() as i64,
        tools: value.get("tools")?.as_array()?.clone(),
        resources: value.get("resources")?.as_bool()?,
        instructions,
    })
}

/// `McpToolCatalogCacheDocument`: `{ schemaVersion: 1, entries: { [serverId]: entry } }`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpToolCatalogCacheDocument {
    /// Each server's entry.
    pub entries: BTreeMap<String, Arc<McpToolCatalogEntry>>,
}

impl McpToolCatalogCacheDocument {
    fn to_value(&self) -> Value {
        let mut entries = Object::new();
        for (server_id, entry) in &self.entries {
            entries.insert(server_id.clone(), entry.to_value());
        }
        let mut root = Object::new();
        root.insert("schemaVersion", Value::Number(MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION));
        root.insert("entries", Value::Object(entries));
        Value::Object(root)
    }

    /// `parseMcpToolCatalogCacheDocument`: a wrong root or schema version is refused; a malformed
    /// entry is skipped.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let root = value.as_object().ok_or("MCP tool catalog cache must be a JSON object.")?;
        if root.get("schemaVersion").and_then(Value::as_f64) != Some(MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION) {
            return Err("MCP tool catalog cache schema version is invalid.".to_owned());
        }
        let raw = root
            .get("entries")
            .and_then(Value::as_object)
            .ok_or("MCP tool catalog cache entries must be an object.")?;
        let entries = raw
            .into_iter()
            .filter(|(server_id, _)| valid_server_id(server_id))
            .filter_map(|(server_id, entry)| Some((server_id.to_string(), Arc::new(parse_entry(entry)?))))
            .take(MCP_TOOL_CATALOG_MAX_ENTRIES)
            .collect();
        Ok(Self { entries })
    }

    /// `pruneMcpToolCatalogDocument`: drop expired entries, then the oldest beyond the entry and byte
    /// limits (`prefer` is dropped last). Returns whether anything was dropped.
    pub fn prune(&mut self, now_ms: i64, limits: &McpToolCatalogLimits, prefer: Option<&str>) -> bool {
        let before = self.entries.len();
        self.entries.retain(|server_id, entry| valid_server_id(server_id) && !entry.is_expired(now_ms, limits.ttl_ms));
        let sizes: BTreeMap<&str, usize> = self
            .entries
            .iter()
            .map(|(server_id, entry)| {
                let key = aiden_json::to_string(&Value::from(server_id.as_str())).len();
                // `"id":{…}` and the comma that separates it from the next entry.
                (server_id.as_str(), key + entry.json_bytes() + 2)
            })
            .collect();
        // The empty document and its trailing newline; the last entry carries no comma.
        let base = aiden_json::to_string(&Self::default().to_value()).len() + 1;
        let mut newest: Vec<(&str, i64)> =
            self.entries.iter().map(|(server_id, entry)| (server_id.as_str(), entry.updated_at)).collect();
        newest.sort_by_key(|(server_id, updated_at)| (prefer != Some(*server_id), std::cmp::Reverse(*updated_at)));
        newest.truncate(limits.max_entries);
        let mut total: usize = base + newest.iter().map(|(id, _)| sizes[id]).sum::<usize>();
        while !newest.is_empty() && total.saturating_sub(1) > limits.max_bytes {
            if let Some((server_id, _)) = newest.pop() {
                total -= sizes[server_id];
            }
        }
        let keep: HashSet<String> = newest.into_iter().map(|(server_id, _)| server_id.to_owned()).collect();
        self.entries.retain(|server_id, _| keep.contains(server_id));
        self.entries.len() != before
    }
}

impl serde::Serialize for McpToolCatalogCacheDocument {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for McpToolCatalogCacheDocument {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Bounds of one cache (`McpToolCatalogCacheStoreOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpToolCatalogLimits {
    /// Age after which an entry is never used.
    pub ttl_ms: i64,
    /// An unchanged entry younger than this is not rewritten.
    pub refresh_ms: i64,
    /// File size limit.
    pub max_bytes: usize,
    /// Entry limit.
    pub max_entries: usize,
}

impl Default for McpToolCatalogLimits {
    fn default() -> Self {
        Self {
            ttl_ms: MCP_TOOL_CATALOG_TTL_MS,
            refresh_ms: MCP_TOOL_CATALOG_REFRESH_MS,
            max_bytes: MCP_TOOL_CATALOG_MAX_FILE_BYTES,
            max_entries: MCP_TOOL_CATALOG_MAX_ENTRIES,
        }
    }
}

/// The cache operation an error belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpToolCatalogOperation {
    /// Startup load and prune.
    Load,
    /// Reading one entry.
    Get,
    /// Writing one entry.
    Set,
    /// Deleting one entry.
    Evict,
    /// Deleting every entry.
    EvictAll,
}

/// Receives cache failures: `(operation, server id, message)`. The cache itself never fails a caller.
pub type McpToolCatalogErrorHandler = Arc<dyn Fn(McpToolCatalogOperation, Option<&str>, &str) + Send + Sync>;

/// The eviction epochs a write was admitted under; an eviction after it refuses the write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpToolCatalogTicket {
    global: u64,
    server: u64,
}

/// `McpToolCatalogCacheStore`: the 0600, single-line `mcp-tool-catalog-cache.json`. It is
/// regenerable, so an unreadable file is replaced without a rescue copy.
pub struct McpToolCatalogCacheStore {
    store: DataStore<McpToolCatalogCacheDocument>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    limits: McpToolCatalogLimits,
    on_error: Option<McpToolCatalogErrorHandler>,
    global_epoch: AtomicU64,
    server_epochs: Mutex<BTreeMap<String, u64>>,
    /// Held by a write from its admission check to its publication, and by every eviction.
    write_gate: Mutex<()>,
}

impl std::fmt::Debug for McpToolCatalogCacheStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpToolCatalogCacheStore").field("limits", &self.limits).finish_non_exhaustive()
    }
}

impl McpToolCatalogCacheStore {
    /// The cache file in `root`.
    pub fn new(
        root: impl Into<PathBuf>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        limits: McpToolCatalogLimits,
        on_error: Option<McpToolCatalogErrorHandler>,
    ) -> Self {
        let options = DataStoreOptions {
            max_bytes: Some(limits.max_bytes as u64),
            file_mode: Some(0o600),
            compact: true,
            preserve_corrupt_file: false,
            try_normalize: Some(Arc::new(|value| {
                McpToolCatalogCacheDocument::parse(value).map_err(aiden_fs::error::StoreError::other)
            })),
            ..DataStoreOptions::default()
        };
        Self {
            store: DataStore::at(
                MCP_TOOL_CATALOG_CACHE_FILENAME,
                McpToolCatalogCacheDocument::default(),
                root,
                options,
            ),
            now,
            limits,
            on_error,
            global_epoch: AtomicU64::new(0),
            server_epochs: Mutex::new(BTreeMap::new()),
            write_gate: Mutex::new(()),
        }
    }

    fn gate(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write_gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn report(&self, operation: McpToolCatalogOperation, server_id: Option<&str>, message: &str) {
        if let Some(on_error) = &self.on_error {
            on_error(operation, server_id, message);
        }
    }

    fn epochs(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, u64>> {
        self.server_epochs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The epochs a write for `server_id` starts under. Take it before the check that the listing is
    /// still wanted: an eviction after that check then refuses the write.
    pub fn ticket(&self, server_id: &str) -> McpToolCatalogTicket {
        McpToolCatalogTicket {
            global: self.global_epoch.load(Ordering::SeqCst),
            server: self.epochs().get(server_id).copied().unwrap_or_default(),
        }
    }

    /// `loadAndPrune`: read the file once at startup and drop expired entries from it.
    pub fn load_and_prune(&self) -> Arc<McpToolCatalogCacheDocument> {
        let attempt = || {
            let mut document = (*self.store.load_shared()?).clone();
            if !document.prune((self.now)(), &self.limits, None) {
                return self.store.load_shared();
            }
            self.store.mutate(|draft| {
                draft.prune((self.now)(), &self.limits, None);
                Ok(())
            })?;
            self.store.load_shared()
        };
        attempt().unwrap_or_else(|error| {
            self.report(McpToolCatalogOperation::Load, None, &error.to_string());
            Arc::default()
        })
    }

    /// `get`: `server`'s entry when it matches the fingerprint and has not expired.
    pub fn get(&self, server: &McpServer, oauth_marker: Option<&str>) -> Option<Arc<McpToolCatalogEntry>> {
        let fingerprint = mcp_tool_catalog_fingerprint(server, oauth_marker)?;
        let document = match self.store.load_shared() {
            Ok(document) => document,
            Err(error) => {
                self.report(McpToolCatalogOperation::Get, Some(&server.id), &error.to_string());
                return None;
            }
        };
        let entry = document.entries.get(&server.id)?;
        (entry.fingerprint == fingerprint && !entry.is_expired((self.now)(), self.limits.ttl_ms))
            .then(|| Arc::clone(entry))
    }

    /// `set`: persist one server's catalog, dropping expired and then the oldest entries to stay
    /// under the file limit. Unchanged content within the refresh interval writes nothing. Returns
    /// whether the catalog is on disk.
    pub fn set(&self, server_id: &str, entry: &McpToolCatalogEntry, ticket: McpToolCatalogTicket) -> bool {
        if !valid_server_id(server_id) {
            return false;
        }
        let Some(entry) = sanitize_mcp_tool_catalog_entry(entry).map(Arc::new) else {
            self.report(
                McpToolCatalogOperation::Set,
                Some(server_id),
                "MCP tool catalog entry exceeded size or validation bounds.",
            );
            return false;
        };
        let current = || self.ticket(server_id) == ticket;
        let mut single = McpToolCatalogCacheDocument::default();
        single.entries.insert(server_id.to_owned(), Arc::clone(&entry));
        if aiden_json::to_string(&single.to_value()).len() + 1 > self.limits.max_bytes {
            self.report(
                McpToolCatalogOperation::Set,
                Some(server_id),
                "MCP tool catalog entry exceeds the cache file byte limit.",
            );
            return false;
        }
        let _gate = self.gate();
        let outcome = self.store.load_shared().and_then(|document| {
            if !current() {
                return Ok(false);
            }
            if document.entries.get(server_id).is_some_and(|existing| {
                existing.same_content(&entry)
                    && !existing.is_expired((self.now)(), self.limits.ttl_ms)
                    && entry.updated_at - existing.updated_at < self.limits.refresh_ms
            }) {
                return Ok(true);
            }
            self.store.update(
                |draft| {
                    draft.entries.insert(server_id.to_owned(), Arc::clone(&entry));
                    draft.prune((self.now)(), &self.limits, Some(server_id));
                    Ok(draft.entries.contains_key(server_id))
                },
                &current,
                None,
            )
        });
        match outcome {
            Ok(written) => written,
            // Evicted while the write was queued: nothing was published.
            Err(aiden_fs::error::StoreError::NotCurrent) => false,
            Err(error) => {
                self.report(McpToolCatalogOperation::Set, Some(server_id), &error.to_string());
                false
            }
        }
    }

    /// `evict`: refuse every write admitted before now and delete the server's entry.
    pub fn evict(&self, server_id: &str) {
        if !valid_server_id(server_id) {
            return;
        }
        *self.epochs().entry(server_id.to_owned()).or_default() += 1;
        // A write that passed its last check before the bump holds the gate until it is published;
        // the delete below then removes it.
        let _gate = self.gate();
        let outcome = self.store.load_shared().and_then(|document| {
            if !document.entries.contains_key(server_id) {
                return Ok(());
            }
            self.store.mutate(|draft| {
                draft.entries.remove(server_id);
                Ok(())
            })
        });
        if let Err(error) = outcome {
            self.report(McpToolCatalogOperation::Evict, Some(server_id), &error.to_string());
        }
    }

    /// `evictAll`: refuse every write admitted before now and empty the file (Reset connections).
    pub fn evict_all(&self) {
        self.global_epoch.fetch_add(1, Ordering::SeqCst);
        let _gate = self.gate();
        if let Err(error) = self.store.save(McpToolCatalogCacheDocument::default(), &|| true) {
            self.report(McpToolCatalogOperation::EvictAll, None, &error.to_string());
        }
    }
}

/// `McpRetainedCatalogs`: the catalogs held in memory across unexpected closes and idle expiry, until
/// an explicit eviction, a changed fingerprint or the TTL.
#[derive(Debug)]
pub struct McpRetainedCatalogs {
    entries: BTreeMap<String, Arc<McpToolCatalogEntry>>,
    ttl_ms: i64,
}

impl Default for McpRetainedCatalogs {
    fn default() -> Self {
        Self { entries: BTreeMap::new(), ttl_ms: MCP_TOOL_CATALOG_TTL_MS }
    }
}

impl McpRetainedCatalogs {
    /// The unexpired entry, whatever its fingerprint.
    pub fn peek(&mut self, server_id: &str, now_ms: i64) -> Option<Arc<McpToolCatalogEntry>> {
        let entry = self.entries.get(server_id)?;
        if entry.is_expired(now_ms, self.ttl_ms) {
            self.entries.remove(server_id);
            return None;
        }
        Some(Arc::clone(entry))
    }

    /// The entry for exactly this configuration and grant; one that no longer matches is dropped.
    pub fn get(
        &mut self,
        server: &McpServer,
        oauth_marker: Option<&str>,
        now_ms: i64,
    ) -> Option<Arc<McpToolCatalogEntry>> {
        let fingerprint = mcp_tool_catalog_fingerprint(server, oauth_marker)?;
        let entry = self.peek(&server.id, now_ms)?;
        if entry.fingerprint != fingerprint {
            self.entries.remove(&server.id);
            return None;
        }
        Some(entry)
    }

    /// Keep an entry [`sanitize_mcp_tool_catalog_entry`] accepted.
    pub fn set(&mut self, server_id: &str, entry: Arc<McpToolCatalogEntry>) {
        if valid_server_id(server_id) {
            self.entries.insert(server_id.to_owned(), entry);
        }
    }

    /// Drop one server's entry.
    pub fn evict(&mut self, server_id: &str) {
        self.entries.remove(server_id);
    }

    /// Drop every entry.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}
