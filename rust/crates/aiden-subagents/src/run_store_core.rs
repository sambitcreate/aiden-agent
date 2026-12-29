//! Private subagent V1 run store (`subagent-run-store-core.ts`).
//!
//! Enforces strict RFC 8259 duplicate-key rejection (including `\uXXXX`-escaped keys),
//! fail-closed preservation of unreadable evidence, descriptor-bound atomic writes with
//! generation CAS conflict retry, startup reconciliation of active runs to `interrupted`,
//! and crash-recoverable chat deletion tombstones.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::Mutex;

use crate::run_store_io::{
    MAX_SUBAGENT_RUN_STORE_BYTES, NativeRunStoreHooks, NativeSubagentRunStoreStorage, SubagentRunStoreFailure,
    SubagentRunStoreReadResult, SubagentRunStoreStatResult, SubagentRunStoreStorage, SubagentRunStoreStorageError,
};
use crate::safe_text::is_safe_subagent_identifier;
use crate::stored_text::{filter_saved_run, saved_as_main_reads_it};
use crate::wire::{
    SubagentEffectActivityV1, SubagentRunSnapshotV1, SubagentRunState, parse_subagent_run_snapshot_v1,
    same_subagent_run_snapshot_identity_v1, subagent_run_snapshot_progresses_v1,
};

pub const SUBAGENT_RUN_STORE_V1_VERSION: u8 = 1;
pub const MAX_STORED_SUBAGENT_RUNS: usize = 512;
pub const MAX_SUBAGENT_CHAT_TOMBSTONES: usize = 512;
const MAX_NATIVE_GENERATION_CONFLICT_RETRIES: usize = 1;

/// Persisted V1 run-store database.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRunDatabaseV1 {
    pub version: u8,
    pub runs: Vec<SubagentRunSnapshotV1>,
    pub pending_chat_deletions: Vec<String>,
}

/// Errors from V1 run store operations.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct SubagentRunStoreError(pub String);

impl From<SubagentRunStoreStorageError> for SubagentRunStoreError {
    fn from(err: SubagentRunStoreStorageError) -> Self {
        Self(err.to_string())
    }
}

/// Strict RFC 8259 JSON scanner that rejects BOMs, duplicate object keys (even when encoded with
/// `\uXXXX` escapes or nested), invalid escapes, and trailing tokens.
pub fn assert_unique_json_object_keys(raw: &str) -> Result<(), String> {
    if raw.starts_with('\u{feff}') {
        return Err("Unexpected UTF-8 BOM in JSON evidence.".to_owned());
    }
    let bytes = raw.as_bytes();
    let mut scanner = JsonScanner { bytes, pos: 0 };
    scanner.skip_ws();
    scanner.parse_value(0)?;
    scanner.skip_ws();
    if scanner.pos != bytes.len() {
        return Err("Trailing characters after JSON document.".to_owned());
    }
    Ok(())
}

struct JsonScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonScanner<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<(), String> {
        if depth > 128 {
            return Err("JSON nesting depth exceeded.".to_owned());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => {
                self.parse_string()?;
                Ok(())
            }
            Some(b't') => self.expect_literal(b"true"),
            Some(b'f') => self.expect_literal(b"false"),
            Some(b'n') => self.expect_literal(b"null"),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err("Unexpected token in JSON.".to_owned()),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err("Invalid JSON literal.".to_owned())
        }
    }

    fn parse_number(&mut self) -> Result<(), String> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("Invalid JSON number.".to_owned()),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("Invalid JSON fraction.".to_owned());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("Invalid JSON exponent.".to_owned());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Ok(())
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("Expected string.".to_owned());
        }
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "Invalid UTF-8 in JSON string.".to_owned())?;
                let decoded: String =
                    serde_json::from_str(slice).map_err(|e| format!("Invalid JSON string escape: {e}"))?;
                return Ok(decoded);
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err("Unterminated JSON string escape.".to_owned());
                }
                self.pos += 1;
            } else if b < 0x20 {
                return Err("Unescaped control character in JSON string.".to_owned());
            } else {
                self.pos += 1;
            }
        }
        Err("Unterminated JSON string.".to_owned())
    }

    fn parse_object(&mut self, depth: usize) -> Result<(), String> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut keys = HashSet::<String>::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if !keys.insert(key) {
                return Err("Duplicate JSON object key.".to_owned());
            }
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("Expected ':' in JSON object.".to_owned());
            }
            self.pos += 1;
            self.parse_value(depth)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err("Expected ',' or '}' in JSON object.".to_owned()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<(), String> {
        self.pos += 1; // '['
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.parse_value(depth)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err("Expected ',' or ']' in JSON array.".to_owned()),
            }
        }
    }
}

/// Lossless non-normalizing V1 parser used by V2 migration (`parseSubagentRunDatabaseV1ForMigration`).
pub fn parse_subagent_run_database_v1_for_migration(raw: &str) -> Result<SubagentRunDatabaseV1, SubagentRunStoreError> {
    if raw.len() > MAX_SUBAGENT_RUN_STORE_BYTES {
        return Err(SubagentRunStoreError(
            "Subagent run store contains oversized evidence and was preserved.".to_owned(),
        ));
    }
    assert_unique_json_object_keys(raw)
        .map_err(|e| SubagentRunStoreError(format!("Invalid V1 run-store JSON ({e}).")))?;
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| SubagentRunStoreError("Invalid V1 run-store JSON.".to_owned()))?;
    let obj = val.as_object().ok_or_else(|| SubagentRunStoreError("Invalid V1 run-store root object.".to_owned()))?;
    for key in obj.keys() {
        if key != "version" && key != "runs" && key != "pendingChatDeletions" {
            return Err(SubagentRunStoreError("Invalid V1 run-store root keys; cannot normalize.".to_owned()));
        }
    }
    if obj.get("version").and_then(serde_json::Value::as_u64) != Some(SUBAGENT_RUN_STORE_V1_VERSION as u64) {
        return Err(SubagentRunStoreError("Invalid V1 run-store version.".to_owned()));
    }
    let raw_runs = obj
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| SubagentRunStoreError("Invalid V1 run-store runs array.".to_owned()))?;
    if raw_runs.len() > MAX_STORED_SUBAGENT_RUNS {
        return Err(SubagentRunStoreError("Invalid V1 run-store run count.".to_owned()));
    }
    let mut pending = Vec::new();
    let mut pending_set = HashSet::new();
    if let Some(raw_pending) = obj.get("pendingChatDeletions") {
        let arr = raw_pending
            .as_array()
            .ok_or_else(|| SubagentRunStoreError("Invalid pendingChatDeletions array.".to_owned()))?;
        if arr.len() > MAX_SUBAGENT_CHAT_TOMBSTONES {
            return Err(SubagentRunStoreError("Too many pending chat deletions in V1 store.".to_owned()));
        }
        for item in arr {
            let id =
                item.as_str().ok_or_else(|| SubagentRunStoreError("Invalid pendingChatDeletions entry.".to_owned()))?;
            if !is_safe_subagent_identifier(id) || !pending_set.insert(id.to_owned()) {
                return Err(SubagentRunStoreError("Invalid or duplicate pendingChatDeletions entry.".to_owned()));
            }
            pending.push(id.to_owned());
        }
    }
    let mut runs = Vec::with_capacity(raw_runs.len());
    let mut seen_run_ids = HashSet::new();
    for raw_run in raw_runs {
        // Electron may have saved its text under narrower rules.
        let mut run = raw_run.clone();
        filter_saved_run(&mut run);
        let parsed = parse_subagent_run_snapshot_v1(&run).ok_or_else(|| {
            SubagentRunStoreError("Invalid V1 run snapshot; lossless migration refuses to normalize.".to_owned())
        })?;
        if !seen_run_ids.insert(parsed.run_id.clone()) {
            return Err(SubagentRunStoreError("V1 store contains duplicate runs.".to_owned()));
        }
        if pending_set.contains(&parsed.chat_id) {
            return Err(SubagentRunStoreError("V1 store contains deletion-owned runs.".to_owned()));
        }
        runs.push(parsed);
    }
    Ok(SubagentRunDatabaseV1 { version: SUBAGENT_RUN_STORE_V1_VERSION, runs, pending_chat_deletions: pending })
}

/// Lenient-on-individual-runs but strict-on-envelope V1 parser used by `SubagentRunStoreV1::read`.
/// Returns `(database, needs_rewrite)`.
fn parse_v1_store_bytes(bytes: &[u8]) -> Result<(SubagentRunDatabaseV1, bool), SubagentRunStoreError> {
    let raw = std::str::from_utf8(bytes).map_err(|_| {
        SubagentRunStoreError("Subagent run store contains unreadable evidence and was preserved.".to_owned())
    })?;
    if raw.len() > MAX_SUBAGENT_RUN_STORE_BYTES || assert_unique_json_object_keys(raw).is_err() {
        return Err(SubagentRunStoreError(
            "Subagent run store contains unreadable evidence and was preserved.".to_owned(),
        ));
    }
    let val: serde_json::Value = serde_json::from_str(raw).map_err(|_| {
        SubagentRunStoreError("Subagent run store contains unreadable evidence and was preserved.".to_owned())
    })?;
    let Some(obj) = val.as_object() else {
        return Err(SubagentRunStoreError(
            "Subagent run store contains unreadable evidence and was preserved.".to_owned(),
        ));
    };
    let legacy_shape = obj.len() == 2 && obj.contains_key("version") && obj.contains_key("runs");
    let current_shape = obj.len() == 3
        && obj.contains_key("version")
        && obj.contains_key("runs")
        && obj.contains_key("pendingChatDeletions");
    if (!legacy_shape && !current_shape)
        || obj.get("version").and_then(serde_json::Value::as_u64) != Some(SUBAGENT_RUN_STORE_V1_VERSION as u64)
    {
        return Err(SubagentRunStoreError(
            "Subagent run store contains unreadable evidence and was preserved.".to_owned(),
        ));
    }
    let Some(raw_runs) = obj.get("runs").and_then(serde_json::Value::as_array) else {
        return Err(SubagentRunStoreError(
            "Subagent run store contains unreadable evidence and was preserved.".to_owned(),
        ));
    };
    let mut pending = Vec::new();
    let mut pending_set = HashSet::new();
    let mut needs_rewrite = legacy_shape;
    if let Some(raw_pending) = obj.get("pendingChatDeletions") {
        let Some(arr) = raw_pending.as_array() else {
            return Err(SubagentRunStoreError("Invalid pending subagent chat deletion state.".to_owned()));
        };
        for item in arr {
            let Some(id) = item.as_str() else {
                needs_rewrite = true;
                continue;
            };
            if !is_safe_subagent_identifier(id) {
                needs_rewrite = true;
                continue;
            }
            if pending_set.insert(id.to_owned()) {
                if pending_set.len() > MAX_SUBAGENT_CHAT_TOMBSTONES {
                    return Err(SubagentRunStoreError("Too many subagent chat deletions require recovery.".to_owned()));
                }
                pending.push(id.to_owned());
            } else {
                needs_rewrite = true;
            }
        }
    }

    // Parse runs: drop malformed runs, resolve duplicate runIds (scrub all claimants if owners
    // conflict; keep newest revision if same owner), and drop runs belonging to pending deletions.
    let mut by_run_id: HashMap<String, Option<SubagentRunSnapshotV1>> = HashMap::new();
    let mut conflicting_ids: HashSet<String> = HashSet::new();
    for raw_run in raw_runs {
        let mut run = raw_run.clone();
        let readable = filter_saved_run(&mut run);
        let Some(parsed) = parse_subagent_run_snapshot_v1(&run).filter(|_| readable) else {
            needs_rewrite = true;
            continue;
        };
        if pending_set.contains(&parsed.chat_id) {
            needs_rewrite = true;
            continue;
        }
        if conflicting_ids.contains(&parsed.run_id) {
            needs_rewrite = true;
            continue;
        }
        match by_run_id.get(&parsed.run_id) {
            None => {
                by_run_id.insert(parsed.run_id.clone(), Some(parsed));
            }
            Some(Some(existing)) => {
                needs_rewrite = true;
                if !same_subagent_run_snapshot_identity_v1(existing, &parsed) {
                    conflicting_ids.insert(parsed.run_id.clone());
                    by_run_id.insert(parsed.run_id.clone(), None);
                } else if parsed.revision > existing.revision {
                    by_run_id.insert(parsed.run_id.clone(), Some(parsed));
                }
            }
            Some(None) => {
                needs_rewrite = true;
            }
        }
    }
    let mut runs: Vec<SubagentRunSnapshotV1> = by_run_id.into_values().flatten().collect();
    sort_v1_runs_newest_first(&mut runs);
    if runs.len() > MAX_STORED_SUBAGENT_RUNS {
        runs.truncate(MAX_STORED_SUBAGENT_RUNS);
        needs_rewrite = true;
    }
    Ok((
        SubagentRunDatabaseV1 { version: SUBAGENT_RUN_STORE_V1_VERSION, runs, pending_chat_deletions: pending },
        needs_rewrite,
    ))
}

fn sort_v1_runs_newest_first(runs: &mut [SubagentRunSnapshotV1]) {
    runs.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.started_at.cmp(&a.started_at))
            .then_with(|| a.run_id.cmp(&b.run_id))
    });
}

const MAX_SAFE_JS_INTEGER: u64 = 9_007_199_254_740_991;

fn interrupt_active_v1(run: &SubagentRunSnapshotV1, now: i64) -> Option<SubagentRunSnapshotV1> {
    if run.state.is_terminal() {
        return None;
    }
    if run.revision >= MAX_SAFE_JS_INTEGER {
        return None;
    }
    let updated_at = run.updated_at.max(now);
    let mut next = run.clone();
    next.revision += 1;
    next.state = SubagentRunState::Interrupted;
    next.updated_at = updated_at;
    next.finished_at = Some(updated_at);
    next.activity = Some("Interrupted after Aiden restarted.".to_owned());
    Some(next)
}

/// Factory creating a `SubagentRunStoreStorage` for a directory path.
pub type StorageFactory = Arc<dyn Fn(PathBuf) -> Arc<dyn SubagentRunStoreStorage> + Send + Sync>;

/// Options for `SubagentRunStoreV1`.
pub struct SubagentRunStoreV1Options {
    pub storage_factory: Option<StorageFactory>,
    pub hooks: NativeRunStoreHooks,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub max_runs: usize,
}

impl Default for SubagentRunStoreV1Options {
    fn default() -> Self {
        Self {
            storage_factory: None,
            hooks: NativeRunStoreHooks::default(),
            now: None,
            max_runs: MAX_STORED_SUBAGENT_RUNS,
        }
    }
}

struct V1Tombstone {
    in_flight_attempts: usize,
    committed: bool,
}

struct V1Inner {
    storage: Arc<dyn SubagentRunStoreStorage>,
    initialized: bool,
    pending_dir_sync: bool,
    cache: Option<(SubagentRunDatabaseV1, String)>,
}

/// Serialized private V1 run store (`createSubagentRunStore`).
pub struct SubagentRunStoreV1 {
    inner: Mutex<V1Inner>,
    deleted_chats: std::sync::Mutex<HashMap<String, V1Tombstone>>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    max_runs: usize,
}

impl SubagentRunStoreV1 {
    pub fn new(directory: impl Into<PathBuf>, options: SubagentRunStoreV1Options) -> Self {
        let dir = directory.into();
        let storage: Arc<dyn SubagentRunStoreStorage> = match options.storage_factory {
            Some(factory) => factory(dir),
            None => Arc::new(NativeSubagentRunStoreStorage::with_hooks(dir, options.hooks)),
        };
        let now =
            options.now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));
        Self {
            inner: Mutex::new(V1Inner { storage, initialized: false, pending_dir_sync: false, cache: None }),
            deleted_chats: std::sync::Mutex::new(HashMap::new()),
            now,
            max_runs: options.max_runs.clamp(1, MAX_STORED_SUBAGENT_RUNS),
        }
    }

    fn current_time(&self) -> i64 {
        (self.now)().max(0)
    }

    fn hydrate_pending_chat_deletions(&self, db: &SubagentRunDatabaseV1) {
        if let Ok(mut map) = self.deleted_chats.lock() {
            for chat_id in &db.pending_chat_deletions {
                map.entry(chat_id.clone())
                    .and_modify(|t| t.committed = true)
                    .or_insert(V1Tombstone { in_flight_attempts: 0, committed: true });
            }
        }
    }

    fn reconcile_tombstones_with_durable_snapshot(&self, db: &SubagentRunDatabaseV1) {
        self.hydrate_pending_chat_deletions(db);
        if let Ok(mut map) = self.deleted_chats.lock() {
            let durable: HashSet<&str> = db.pending_chat_deletions.iter().map(String::as_str).collect();
            map.retain(|k, v| durable.contains(k.as_str()) || v.in_flight_attempts > 0);
        }
    }

    fn is_chat_tombstoned(&self, chat_id: &str) -> bool {
        self.deleted_chats.lock().is_ok_and(|map| map.contains_key(chat_id))
    }

    async fn read_inner(
        &self,
        guard: &mut V1Inner,
        reconcile_active: bool,
        force_durable_read: bool,
        force_full_read: bool,
    ) -> Result<(SubagentRunDatabaseV1, String), SubagentRunStoreError> {
        if guard.pending_dir_sync {
            guard.storage.sync_directory().await?;
            guard.pending_dir_sync = false;
        }
        if !reconcile_active
            && !force_full_read
            && let Some((ref db, ref cached_gen)) = guard.cache
        {
            match guard.storage.stat() {
                None => {
                    if !force_durable_read {
                        return Ok((db.clone(), cached_gen.clone()));
                    }
                }
                Some(stat_fut) => match stat_fut.await {
                    Ok(SubagentRunStoreStatResult::Data { generation }) if &generation == cached_gen => {
                        return Ok((db.clone(), cached_gen.clone()));
                    }
                    Ok(SubagentRunStoreStatResult::Missing) if cached_gen == "missing" => {
                        return Ok((db.clone(), cached_gen.clone()));
                    }
                    Ok(SubagentRunStoreStatResult::Oversized { .. }) => {
                        guard.cache = None;
                        return Err(SubagentRunStoreError(
                            "Subagent run store contains unreadable evidence and was preserved.".to_owned(),
                        ));
                    }
                    Ok(_) => {
                        guard.cache = None;
                    }
                    Err(err) if err.failure == SubagentRunStoreFailure::InvalidMode => {
                        guard.cache = None;
                    }
                    Err(err) => {
                        guard.cache = None;
                        return Err(err.into());
                    }
                },
            }
        }
        let read_res = guard.storage.read().await?;
        let (mut db, mut needs_write, generation) = match read_res {
            SubagentRunStoreReadResult::Missing => (
                SubagentRunDatabaseV1 {
                    version: SUBAGENT_RUN_STORE_V1_VERSION,
                    runs: Vec::new(),
                    pending_chat_deletions: Vec::new(),
                },
                false,
                "missing".to_owned(),
            ),
            SubagentRunStoreReadResult::Oversized { .. } => {
                guard.cache = None;
                return Err(SubagentRunStoreError(
                    "Subagent run store contains unreadable evidence and was preserved.".to_owned(),
                ));
            }
            SubagentRunStoreReadResult::Data { contents, generation } => {
                let (parsed, rewrite) = parse_v1_store_bytes(&contents)?;
                (parsed, rewrite, generation)
            }
        };
        if reconcile_active {
            let now = self.current_time();
            let mut next_runs = Vec::with_capacity(db.runs.len());
            for run in db.runs {
                if run.state.is_terminal() {
                    next_runs.push(run);
                } else {
                    needs_write = true;
                    if let Some(interrupted) = interrupt_active_v1(&run, now) {
                        next_runs.push(interrupted);
                    }
                }
            }
            db.runs = next_runs;
            sort_v1_runs_newest_first(&mut db.runs);
        }
        self.hydrate_pending_chat_deletions(&db);
        let mut final_gen = generation;
        if needs_write {
            final_gen = self.write_inner(guard, &final_gen, &db).await?;
        }
        guard.cache = Some((db.clone(), final_gen.clone()));
        Ok((db, final_gen))
    }

    async fn write_inner(
        &self,
        guard: &mut V1Inner,
        expected: &str,
        db: &SubagentRunDatabaseV1,
    ) -> Result<String, SubagentRunStoreError> {
        let mut serialized = serde_json::to_string_pretty(db)
            .map_err(|e| SubagentRunStoreError(format!("Failed to serialize V1 run store: {e}")))?;
        serialized.push('\n');
        if serialized.len() > MAX_SUBAGENT_RUN_STORE_BYTES {
            return Err(SubagentRunStoreError("Subagent run store exceeds maximum byte size.".to_owned()));
        }
        guard.cache = None;
        match guard.storage.write(expected, &serialized).await {
            Ok(next_gen) => {
                guard.pending_dir_sync = false;
                guard.cache = Some((db.clone(), next_gen.clone()));
                Ok(next_gen)
            }
            Err(err) => {
                // If directory sync failed after install, mark pending_dir_sync so next op retries
                // without triggering restart reconciliation.
                if err.message.contains("directory sync") {
                    guard.pending_dir_sync = true;
                }
                Err(err.into())
            }
        }
    }

    pub async fn initialize(&self) -> Result<(), SubagentRunStoreError> {
        let mut guard = self.inner.lock().await;
        if guard.initialized {
            return Ok(());
        }
        let _ = guard.storage.cleanup().await?;
        let (db, _) = self.read_inner(&mut guard, true, false, false).await?;
        self.hydrate_pending_chat_deletions(&db);
        guard.initialized = true;
        Ok(())
    }

    pub async fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV1,
    ) -> Result<SubagentRunSnapshotV1, SubagentRunStoreError> {
        let encoded =
            serde_json::to_value(&snapshot).map_err(|e| SubagentRunStoreError(format!("Invalid V1 snapshot: {e}")))?;
        let shown = parse_subagent_run_snapshot_v1(&encoded)
            .ok_or_else(|| SubagentRunStoreError("Invalid subagent run snapshot.".to_owned()))?;
        // The file gets the texts that Electron accepts, and the caller goes on with the readable ones.
        let filter_run = |run: &mut serde_json::Value| {
            filter_saved_run(run);
        };
        let snapshot = saved_as_main_reads_it(&shown, filter_run, parse_subagent_run_snapshot_v1)
            .ok_or_else(|| SubagentRunStoreError("Invalid subagent run snapshot.".to_owned()))?;
        let mut guard = self.inner.lock().await;
        if self.is_chat_tombstoned(&snapshot.chat_id) {
            return Err(SubagentRunStoreError("Subagent history is no longer available for this chat.".to_owned()));
        }
        for attempt in 0..=MAX_NATIVE_GENERATION_CONFLICT_RETRIES {
            let (mut db, generation) = self.read_inner(&mut guard, false, attempt > 0, attempt > 0).await?;
            self.hydrate_pending_chat_deletions(&db);
            if self.is_chat_tombstoned(&snapshot.chat_id) {
                return Err(SubagentRunStoreError("Subagent history is no longer available for this chat.".to_owned()));
            }
            if let Some(pos) = db.runs.iter().position(|r| r.run_id == snapshot.run_id) {
                let existing = &db.runs[pos];
                if !same_subagent_run_snapshot_identity_v1(existing, &snapshot) {
                    return Err(SubagentRunStoreError("Subagent run identity cannot change.".to_owned()));
                }
                if snapshot.revision <= existing.revision {
                    if existing == &snapshot {
                        return Ok(shown);
                    }
                    return Err(SubagentRunStoreError(
                        "Subagent run revisions must increase monotonically.".to_owned(),
                    ));
                }
                if !subagent_run_snapshot_progresses_v1(existing, &snapshot) {
                    return Err(SubagentRunStoreError("Subagent run lifecycle cannot move backward.".to_owned()));
                }
                db.runs[pos] = snapshot.clone();
            } else {
                if db.runs.len() >= self.max_runs {
                    return Err(SubagentRunStoreError("Subagent run history is at capacity.".to_owned()));
                }
                db.runs.push(snapshot.clone());
            }
            sort_v1_runs_newest_first(&mut db.runs);
            match self.write_inner(&mut guard, &generation, &db).await {
                Ok(_) => return Ok(shown),
                Err(err)
                    if attempt < MAX_NATIVE_GENERATION_CONFLICT_RETRIES
                        && (err.0.contains("changed") || err.0.contains("generation")) =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        Err(SubagentRunStoreError("Subagent run store could not merge a newer generation.".to_owned()))
    }

    pub async fn get(&self, run_id: &str) -> Result<Option<SubagentRunSnapshotV1>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        let (db, _) = self.read_inner(&mut guard, false, true, false).await?;
        self.reconcile_tombstones_with_durable_snapshot(&db);
        Ok(db.runs.into_iter().find(|r| r.run_id == run_id && !self.is_chat_tombstoned(&r.chat_id)))
    }

    pub async fn list_by_chat(&self, chat_id: &str) -> Result<Vec<SubagentRunSnapshotV1>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(Vec::new());
        }
        let mut guard = self.inner.lock().await;
        let (db, _) = self.read_inner(&mut guard, false, true, false).await?;
        self.reconcile_tombstones_with_durable_snapshot(&db);
        if self.is_chat_tombstoned(chat_id) {
            return Ok(Vec::new());
        }
        Ok(db.runs.into_iter().filter(|r| r.chat_id == chat_id).collect())
    }

    pub async fn get_with_effect_activity(
        &self,
        run_id: &str,
        chat_id: &str,
    ) -> Result<Option<(SubagentRunSnapshotV1, Vec<SubagentEffectActivityV1>)>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) || !is_safe_subagent_identifier(chat_id) {
            return Ok(None);
        }
        let snap = self.get(run_id).await?;
        Ok(snap.filter(|s| s.chat_id == chat_id).map(|s| (s, Vec::new())))
    }

    pub async fn delete_chat(&self, chat_id: &str) -> Result<(), SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(());
        }
        {
            let mut map =
                self.deleted_chats.lock().map_err(|_| SubagentRunStoreError("Tombstone lock poisoned.".to_owned()))?;
            if !map.contains_key(chat_id) && map.len() >= MAX_SUBAGENT_CHAT_TOMBSTONES {
                return Err(SubagentRunStoreError("Too many subagent history deletions are pending.".to_owned()));
            }
            map.entry(chat_id.to_owned())
                .and_modify(|t| t.in_flight_attempts += 1)
                .or_insert(V1Tombstone { in_flight_attempts: 1, committed: false });
        }

        let mut guard = self.inner.lock().await;
        let result = async {
            let (mut db, generation) = self.read_inner(&mut guard, false, false, false).await?;
            self.hydrate_pending_chat_deletions(&db);
            if !db.pending_chat_deletions.iter().any(|id| id == chat_id)
                && db.pending_chat_deletions.len() >= MAX_SUBAGENT_CHAT_TOMBSTONES
            {
                return Err(SubagentRunStoreError("Too many subagent history deletions are pending.".to_owned()));
            }
            let prev_runs = db.runs.len();
            let prev_pending = db.pending_chat_deletions.len();
            db.runs.retain(|r| r.chat_id != chat_id);
            if !db.pending_chat_deletions.iter().any(|id| id == chat_id) {
                db.pending_chat_deletions.push(chat_id.to_owned());
            }
            if db.runs.len() != prev_runs || db.pending_chat_deletions.len() != prev_pending {
                self.write_inner(&mut guard, &generation, &db).await?;
            }
            if let Ok(mut map) = self.deleted_chats.lock()
                && let Some(t) = map.get_mut(chat_id)
            {
                t.committed = true;
            }
            Ok(())
        }
        .await;

        let mut durable_absence_proven = false;
        if result.is_err() {
            guard.cache = None;
            if let Ok((durable, _)) = self.read_inner(&mut guard, false, true, true).await {
                self.hydrate_pending_chat_deletions(&durable);
                if durable.pending_chat_deletions.iter().any(|id| id == chat_id) {
                    if let Ok(mut map) = self.deleted_chats.lock()
                        && let Some(t) = map.get_mut(chat_id)
                    {
                        t.committed = true;
                    }
                } else {
                    durable_absence_proven = true;
                }
            }
        }
        if let Ok(mut map) = self.deleted_chats.lock()
            && let Some(t) = map.get_mut(chat_id)
        {
            t.in_flight_attempts = t.in_flight_attempts.saturating_sub(1);
            if !t.committed && t.in_flight_attempts == 0 && durable_absence_proven {
                map.remove(chat_id);
            }
        }
        result
    }

    pub async fn pending_chat_deletions(&self) -> Result<Vec<String>, SubagentRunStoreError> {
        let mut guard = self.inner.lock().await;
        let (db, _) = self.read_inner(&mut guard, false, true, false).await?;
        self.reconcile_tombstones_with_durable_snapshot(&db);
        Ok(db.pending_chat_deletions)
    }

    pub async fn complete_chat_deletion(&self, chat_id: &str) -> Result<(), SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(());
        }
        let mut guard = self.inner.lock().await;
        let (mut db, generation) = self.read_inner(&mut guard, false, false, false).await?;
        self.hydrate_pending_chat_deletions(&db);
        let prev_runs = db.runs.len();
        let prev_pending = db.pending_chat_deletions.len();
        db.runs.retain(|r| r.chat_id != chat_id);
        db.pending_chat_deletions.retain(|id| id != chat_id);
        if db.runs.len() != prev_runs || db.pending_chat_deletions.len() != prev_pending {
            self.write_inner(&mut guard, &generation, &db).await?;
        }
        if let Ok(mut map) = self.deleted_chats.lock()
            && let Some(t) = map.get(chat_id)
            && t.in_flight_attempts == 0
        {
            map.remove(chat_id);
        }
        Ok(())
    }

    pub async fn flush(&self) -> Result<(), SubagentRunStoreError> {
        let _guard = self.inner.lock().await;
        Ok(())
    }

    pub async fn close(&self) -> Result<(), SubagentRunStoreError> {
        let guard = self.inner.lock().await;
        guard.storage.close().await?;
        Ok(())
    }
}

/// Reconciles crash-recoverable pending chat deletions (`reconcilePendingChatDeletions`).
pub async fn reconcile_pending_chat_deletions<S, F, Fut>(
    store: &S,
    mut remove_chat: F,
) -> Result<Vec<String>, SubagentRunStoreError>
where
    S: PendingChatDeletionStore + ?Sized,
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<(), SubagentRunStoreError>>,
{
    let pending = store.pending_chat_deletions_box().await?;
    let mut reconciled = Vec::with_capacity(pending.len());
    for chat_id in pending {
        remove_chat(chat_id.clone()).await?;
        store.complete_chat_deletion_box(&chat_id).await?;
        reconciled.push(chat_id);
    }
    Ok(reconciled)
}

/// Minimal trait for `reconcile_pending_chat_deletions` (implemented by V1, V2, and Dispatcher).
pub trait PendingChatDeletionStore: Send + Sync {
    fn pending_chat_deletions_box(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>>;
    fn complete_chat_deletion_box<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>>;
}

impl PendingChatDeletionStore for SubagentRunStoreV1 {
    fn pending_chat_deletions_box(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>> {
        Box::pin(self.pending_chat_deletions())
    }
    fn complete_chat_deletion_box<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(self.complete_chat_deletion(chat_id))
    }
}
