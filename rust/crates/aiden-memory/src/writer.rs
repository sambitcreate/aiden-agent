//! The writable shared memory store (`main/services/memory-store.ts`).
//!
//! The database is `<root>/memory-v1.sqlite`: WAL, `synchronous = FULL`, FTS5 facts and
//! document metadata, legacy imports keyed by file fingerprint, and one-time scope aliases.
//! The desktop opens `<configDir>/memory` with a 100 ms busy timeout so a concurrent CLI write
//! cannot stall it; the CLI uses the 5 s default. Files are 0600 and the directory 0700.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::Clock;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};

use crate::store::{
    DEFAULT_BUSY_TIMEOUT_MS, MAX_ALWAYS_ON, MEMORY_DATABASE_FILENAME, MemoryError, MemoryFact, MemoryProvenance,
    MemoryRecallResult, MemorySearchResult, fts_query, normalize_memory_text, safe_id,
};

/// `MAX_SCOPE_FACTS`.
pub const MAX_SCOPE_FACTS: usize = 2_000;
/// `MAX_SCOPE_DOCUMENTS`.
pub const MAX_SCOPE_DOCUMENTS: usize = 5_000;
/// `MAX_CHAT_DOCUMENTS`.
pub const MAX_CHAT_DOCUMENTS: usize = 1_000;
/// `MAX_PREPARED_CHAT_CACHES`.
pub const MAX_PREPARED_CHAT_CACHES: usize = 64;

const SCHEMA: &str = r"
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
CREATE TABLE IF NOT EXISTS memory_facts (
  id TEXT PRIMARY KEY,
  scope_kind TEXT NOT NULL CHECK (scope_kind IN ('bot', 'workspace')),
  scope_id TEXT NOT NULL,
  normalized_text TEXT NOT NULL,
  provenance_kind TEXT NOT NULL CHECK (provenance_kind IN ('user_edit', 'chat_message')),
  source_id TEXT,
  source_chat_id TEXT,
  source_message_id TEXT,
  source_turn_id TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  confidence REAL NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
  expires_at INTEGER,
  review_state TEXT NOT NULL CHECK (review_state = 'approved'),
  state TEXT NOT NULL CHECK (state IN ('active', 'superseded')),
  supersedes_id TEXT REFERENCES memory_facts(id),
  always_on INTEGER NOT NULL CHECK (always_on IN (0, 1)),
  CHECK (
    (provenance_kind = 'user_edit' AND source_id IS NOT NULL AND source_chat_id IS NULL AND source_message_id IS NULL)
    OR
    (provenance_kind = 'chat_message' AND source_id IS NULL AND source_chat_id IS NOT NULL AND source_message_id IS NOT NULL)
  )
);
CREATE UNIQUE INDEX IF NOT EXISTS memory_active_text
  ON memory_facts(scope_kind, scope_id, normalized_text) WHERE state = 'active';
CREATE INDEX IF NOT EXISTS memory_scope_state
  ON memory_facts(scope_kind, scope_id, state, always_on, updated_at);
CREATE INDEX IF NOT EXISTS memory_facts_source_chat
  ON memory_facts(source_chat_id, provenance_kind);
CREATE INDEX IF NOT EXISTS memory_facts_supersedes
  ON memory_facts(supersedes_id);
CREATE VIRTUAL TABLE IF NOT EXISTS memory_facts_fts USING fts5(
  normalized_text,
  content='memory_facts',
  content_rowid='rowid',
  tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS memory_facts_ai AFTER INSERT ON memory_facts BEGIN
  INSERT INTO memory_facts_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
END;
CREATE TRIGGER IF NOT EXISTS memory_facts_ad AFTER DELETE ON memory_facts BEGIN
  INSERT INTO memory_facts_fts(memory_facts_fts, rowid, normalized_text)
    VALUES ('delete', old.rowid, old.normalized_text);
END;
CREATE TRIGGER IF NOT EXISTS memory_facts_au AFTER UPDATE OF normalized_text ON memory_facts BEGIN
  INSERT INTO memory_facts_fts(memory_facts_fts, rowid, normalized_text)
    VALUES ('delete', old.rowid, old.normalized_text);
  INSERT INTO memory_facts_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
END;
CREATE TABLE IF NOT EXISTS memory_documents (
  id TEXT PRIMARY KEY,
  scope_kind TEXT NOT NULL CHECK (scope_kind IN ('bot', 'workspace')),
  scope_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('transcript', 'artifact')),
  normalized_text TEXT NOT NULL,
  source_chat_id TEXT NOT NULL,
  source_id TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS memory_documents_scope
  ON memory_documents(scope_kind, scope_id, source_chat_id, updated_at);
CREATE INDEX IF NOT EXISTS memory_documents_source_chat
  ON memory_documents(source_chat_id);
CREATE VIRTUAL TABLE IF NOT EXISTS memory_documents_fts USING fts5(
  normalized_text,
  content='memory_documents',
  content_rowid='rowid',
  tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS memory_documents_ai AFTER INSERT ON memory_documents BEGIN
  INSERT INTO memory_documents_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
END;
CREATE TRIGGER IF NOT EXISTS memory_documents_ad AFTER DELETE ON memory_documents BEGIN
  INSERT INTO memory_documents_fts(memory_documents_fts, rowid, normalized_text)
    VALUES ('delete', old.rowid, old.normalized_text);
END;
";

/// A memory scope (`MemoryScope`); the store only writes `workspace` scopes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemoryScope {
    /// `workspace` (the schema still admits the legacy `bot`).
    pub kind: String,
    /// The scope id.
    pub id: String,
}

impl MemoryScope {
    /// `{ kind: "workspace", id }`.
    pub fn workspace(id: impl Into<String>) -> Self {
        Self { kind: "workspace".to_owned(), id: id.into() }
    }
}

/// `MemoryFactInput`.
#[derive(Debug, Clone)]
pub struct MemoryFactInput {
    /// Caller-chosen id.
    pub id: Option<String>,
    /// The scope.
    pub scope: MemoryScope,
    /// The fact text.
    pub text: String,
    /// Where it came from.
    pub provenance: MemoryProvenance,
    /// 0..=1, default 1.
    pub confidence: Option<f64>,
    /// Future epoch ms.
    pub expires_at: Option<i64>,
    /// The active fact this replaces.
    pub supersedes_id: Option<String>,
    /// Always included in prompt context.
    pub always_on: bool,
}

/// `MemoryMetadataInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryMetadataInput {
    /// Document id (`memory-doc-…`).
    pub id: String,
    /// `transcript` or `artifact`.
    pub kind: String,
    /// The text to index.
    pub text: String,
    /// The chat the document belongs to.
    pub chat_id: String,
    /// The message, attachment, visual or artifact the document describes.
    pub source_id: String,
    /// Source age, never the time of a passive refresh.
    pub created_at: Option<i64>,
}

/// `MemoryIndexResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryIndexResult {
    /// Documents admitted.
    pub accepted: usize,
    /// Documents the projection rejected.
    pub rejected: usize,
    /// Documents evicted to stay under the scope cap.
    pub evicted: usize,
    /// The scope is now at its document cap.
    pub at_capacity: bool,
}

/// `MemoryImportSource`: a legacy `memory-v1.sqlite` to copy rows from.
#[derive(Debug, Clone)]
pub struct MemoryImportSource {
    /// The legacy file.
    pub file: PathBuf,
    /// scope_id remap applied to imported rows.
    pub scope_ids: BTreeMap<String, String>,
}

/// `scopeAliases`: duplicate one scope's rows under another, keeping the originals.
#[derive(Debug, Clone)]
pub struct ScopeAlias {
    /// The source scope.
    pub from: MemoryScope,
    /// The destination scope.
    pub to: MemoryScope,
}

/// The writable memory store.
pub struct MemoryStore {
    root: PathBuf,
    clock: Arc<dyn Clock>,
    busy_timeout_ms: u64,
    imports: Vec<MemoryImportSource>,
    aliases: Vec<ScopeAlias>,
    connection: Mutex<Option<Connection>>,
    prepared: Mutex<HashMap<String, HashMap<String, PreparedDocument>>>,
    /// `PRAGMA data_version` the stored-row mirror matches.
    data_version: Mutex<Option<i64>>,
    /// `chatDocumentCache`: the stored row mirror per `scope\0chat`.
    document_cache: Mutex<HashMap<String, HashMap<String, StoredDocument>>>,
    /// Runs right before each write transaction asks for the lock (`BEGIN IMMEDIATE`).
    before_write_lock: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Debug, Clone)]
struct PreparedDocument {
    kind: String,
    source_id: String,
    raw_text: String,
    created_at: Option<i64>,
    item: Option<Arc<MemoryMetadataInput>>,
}

#[derive(Debug, Clone)]
struct StoredDocument {
    id: String,
    kind: String,
    normalized_text: String,
    source_id: String,
    updated_at: i64,
}

impl MemoryStore {
    /// A store over `<root>/memory-v1.sqlite` with the 5,000 ms default busy timeout.
    pub fn new(root: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        Self {
            root: root.into(),
            clock,
            busy_timeout_ms: DEFAULT_BUSY_TIMEOUT_MS,
            imports: Vec::new(),
            aliases: Vec::new(),
            connection: Mutex::new(None),
            prepared: Mutex::new(HashMap::new()),
            data_version: Mutex::new(None),
            document_cache: Mutex::new(HashMap::new()),
            before_write_lock: None,
        }
    }

    /// Observe the moment each write transaction asks for the SQLite write lock. Another
    /// process (the CLI, a second desktop surface) can commit at exactly that boundary; every
    /// conflict and capacity read runs after it, under the lock, using the admitted time.
    pub fn with_write_lock_observer(mut self, observer: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.before_write_lock = Some(observer);
        self
    }

    /// `BEGIN IMMEDIATE`, after the write-lock observer.
    fn begin_write<'c>(&self, db: &'c mut Connection) -> Result<rusqlite::Transaction<'c>, MemoryError> {
        if let Some(observer) = &self.before_write_lock {
            observer();
        }
        Ok(db.transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    /// Forget every cached view of stored rows after this connection changed them: SQLite's
    /// `data_version` only moves for other connections' commits.
    fn forget_cached_documents(&self) {
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.document_cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// Override the SQLite lock wait (`busyTimeoutMs`).
    pub fn with_busy_timeout_ms(mut self, busy_timeout_ms: u64) -> Self {
        self.busy_timeout_ms = busy_timeout_ms;
        self
    }

    /// Legacy databases absorbed on open (`imports`).
    pub fn with_imports(mut self, imports: Vec<MemoryImportSource>) -> Self {
        self.imports = imports;
        self
    }

    /// One-time in-database scope copies (`scopeAliases`).
    pub fn with_scope_aliases(mut self, aliases: Vec<ScopeAlias>) -> Self {
        self.aliases = aliases;
        self
    }

    /// The database file.
    pub fn file(&self) -> PathBuf {
        self.root.join(MEMORY_DATABASE_FILENAME)
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    /// The store's clock (epoch ms), for callers that stamp proposals alongside it.
    pub fn clock_now(&self) -> i64 {
        self.now()
    }

    /// Opens the database on first use, applies imports/aliases, and purges legacy Bot rows.
    fn with_connection<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T, MemoryError>) -> Result<T, MemoryError> {
        let mut guard = self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(self.open_database()?);
        }
        match guard.as_mut() {
            Some(connection) => f(connection),
            None => Err(MemoryError::Validation("The memory store is unavailable.")),
        }
    }

    fn open_database(&self) -> Result<Connection, MemoryError> {
        private_dir(&self.root)?;
        let file = self.file();
        {
            let _created = std::fs::OpenOptions::new().create(true).append(true).open(&file)?;
        }
        private_file(&file)?;
        let connection = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        connection.busy_timeout(Duration::from_millis(self.busy_timeout_ms))?;
        aiden_fs::sqlite::apply_sqlite_memory_caps(&connection)?;
        aiden_fs::sqlite::initialize_sqlite_reclamation(&connection)?;
        connection.execute_batch(SCHEMA)?;
        add_turn_column(&connection)?;
        self.apply_migrations(&connection)?;
        connection.execute_batch(
            "DELETE FROM memory_facts WHERE scope_kind = 'bot'; DELETE FROM memory_documents WHERE scope_kind = 'bot';",
        )?;
        aiden_fs::sqlite::reclaim_sqlite_pages(&connection);
        self.repair_private_modes();
        Ok(connection)
    }

    fn repair_private_modes(&self) {
        let file = self.file();
        private_file(&file).ok();
        private_file(&PathBuf::from(format!("{}-wal", file.display()))).ok();
        private_file(&PathBuf::from(format!("{}-shm", file.display()))).ok();
    }

    fn apply_migrations(&self, connection: &Connection) -> Result<(), MemoryError> {
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS memory_migrations (key TEXT PRIMARY KEY, applied_at INTEGER NOT NULL);",
        )?;
        if self.imports.is_empty() && self.aliases.is_empty() {
            return Ok(());
        }
        let marker = |key: &str| -> Result<bool, MemoryError> {
            Ok(connection
                .query_row("SELECT 1 FROM memory_migrations WHERE key = ?1", params![key], |_| Ok(()))
                .optional()?
                .is_some())
        };
        let mark = |key: &str, at: i64| -> Result<(), MemoryError> {
            connection.execute(
                "INSERT OR IGNORE INTO memory_migrations (key, applied_at) VALUES (?1, ?2)",
                params![key, at],
            )?;
            Ok(())
        };
        let now = self.now();
        connection.execute_batch("PRAGMA foreign_keys = OFF")?;
        connection.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<(), MemoryError> {
            for source in &self.imports {
                self.import_legacy_database(connection, source, &marker, &mark)?;
            }
            for alias in &self.aliases {
                let key = format!("alias:{}:{}->{}", alias.from.kind, alias.from.id, alias.to.id);
                if marker(&key)? {
                    continue;
                }
                safe_id(&alias.from.id, "scope")?;
                safe_id(&alias.to.id, "scope")?;
                if alias.to.kind != alias.from.kind {
                    mark(&key, now)?;
                    continue;
                }
                connection.execute(
                    "INSERT OR IGNORE INTO memory_facts (
                       id, scope_kind, scope_id, normalized_text, provenance_kind,
                       source_id, source_chat_id, source_message_id, source_turn_id,
                       created_at, updated_at, confidence, expires_at, review_state,
                       state, supersedes_id, always_on
                     )
                     SELECT substr(id, 1, 128) || ':' || substr(?1, 1, 31), scope_kind, ?1, normalized_text, provenance_kind,
                       source_id, source_chat_id, source_message_id, source_turn_id,
                       created_at, updated_at, confidence, expires_at, review_state,
                       state,
                       CASE WHEN supersedes_id IS NULL THEN NULL ELSE substr(supersedes_id, 1, 128) || ':' || substr(?2, 1, 31) END,
                       always_on
                     FROM memory_facts WHERE scope_kind = ?3 AND scope_id = ?4",
                    params![alias.to.id, alias.to.id, alias.from.kind, alias.from.id],
                )?;
                connection.execute(
                    "INSERT OR IGNORE INTO memory_documents (
                       id, scope_kind, scope_id, kind, normalized_text,
                       source_chat_id, source_id, updated_at
                     )
                     SELECT substr(id, 1, 128) || ':' || substr(?1, 1, 31), scope_kind, ?1, kind, normalized_text,
                       source_chat_id, source_id, updated_at
                     FROM memory_documents WHERE scope_kind = ?2 AND scope_id = ?3",
                    params![alias.to.id, alias.from.kind, alias.from.id],
                )?;
                mark(&key, now)?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                connection.execute_batch("COMMIT")?;
                connection.execute_batch("PRAGMA foreign_keys = ON")?;
                Ok(())
            }
            Err(error) => {
                connection.execute_batch("ROLLBACK").ok();
                connection.execute_batch("PRAGMA foreign_keys = ON").ok();
                Err(error)
            }
        }
    }

    fn import_legacy_database(
        &self,
        connection: &Connection,
        source: &MemoryImportSource,
        marker: &dyn Fn(&str) -> Result<bool, MemoryError>,
        mark: &dyn Fn(&str, i64) -> Result<(), MemoryError>,
    ) -> Result<(), MemoryError> {
        let resolved = source.file.clone();
        if resolved == self.file() {
            return Ok(());
        }
        if let (Ok(a), Ok(b)) = (std::fs::canonicalize(&resolved), std::fs::canonicalize(self.file()))
            && a == b
        {
            return Ok(());
        }
        let Ok(info) = std::fs::metadata(&resolved) else { return Ok(()) };
        if !info.is_file() {
            return Ok(());
        }
        let modified = info
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as i64);
        let fingerprint = format!("{}:{}:{modified}", resolved.display(), info.len());
        let Ok(legacy) = Connection::open_with_flags(&resolved, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
            return Ok(());
        };
        legacy.busy_timeout(Duration::from_millis(2_000)).ok();
        drop(aiden_fs::sqlite::apply_sqlite_memory_caps(&legacy));
        let result = (|| -> Result<(), MemoryError> {
            let mut table_names = HashSet::new();
            {
                let mut statement = legacy.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
                let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
                for row in rows {
                    table_names.insert(row?);
                }
            }
            if !table_names.contains("memory_facts") && !table_names.contains("memory_documents") {
                return Ok(());
            }
            let mut fact_columns = HashSet::new();
            if table_names.contains("memory_facts") {
                let mut statement = legacy.prepare("PRAGMA table_info(memory_facts)")?;
                let rows = statement.query_map([], |row| row.get::<_, String>("name"))?;
                for row in rows {
                    fact_columns.insert(row?);
                }
            }
            let turn_column =
                if fact_columns.contains("source_turn_id") { "source_turn_id" } else { "NULL AS source_turn_id" };
            let fact_sql = format!(
                "SELECT id, scope_kind, scope_id, normalized_text, provenance_kind,
                   source_id, source_chat_id, source_message_id, {turn_column},
                   created_at, updated_at, confidence, expires_at, review_state,
                   state, supersedes_id, always_on
                 FROM memory_facts"
            );
            let mut facts = Vec::new();
            if table_names.contains("memory_facts") {
                let mut statement = legacy.prepare(&fact_sql)?;
                let rows = statement.query_map([], legacy_fact_row)?;
                for row in rows {
                    facts.push(row?);
                }
            }
            let mut documents = Vec::new();
            if table_names.contains("memory_documents") {
                let mut statement = legacy.prepare(
                    "SELECT id, scope_kind, scope_id, kind, normalized_text,
                       source_chat_id, source_id, updated_at
                     FROM memory_documents",
                )?;
                let rows = statement.query_map([], legacy_document_row)?;
                for row in rows {
                    documents.push(row?);
                }
            }
            let mut scopes = HashSet::new();
            for row in &facts {
                scopes.insert((row.scope_kind.clone(), row.scope_id.clone()));
            }
            for row in &documents {
                scopes.insert((row.scope_kind.clone(), row.scope_id.clone()));
            }
            for (kind, source_id) in scopes {
                if kind != "workspace" {
                    continue;
                }
                let destination_id = source.scope_ids.get(&source_id).cloned().unwrap_or_else(|| source_id.clone());
                if safe_id(&destination_id, "scope").is_err() {
                    continue;
                }
                let key = format!("import:{fingerprint}:{kind}:{source_id}->{destination_id}");
                if marker(&key)? {
                    continue;
                }
                let remapped = destination_id != source_id;
                let derive = |id: &str| -> String {
                    format!(
                        "{}:{}",
                        id.chars().take(128).collect::<String>(),
                        destination_id.chars().take(31).collect::<String>()
                    )
                };
                for row in facts.iter().filter(|r| r.scope_kind == kind && r.scope_id == source_id) {
                    if safe_id(&row.id, "fact ID").is_err() {
                        continue;
                    }
                    let Ok(text) = normalize_memory_text(&row.normalized_text) else { continue };
                    let id = if remapped { derive(&row.id) } else { row.id.clone() };
                    let supersedes =
                        row.supersedes_id.as_deref().map(|s| if remapped { derive(s) } else { s.to_owned() });
                    let _result = connection.execute(
                        "INSERT OR IGNORE INTO memory_facts (
                           id, scope_kind, scope_id, normalized_text, provenance_kind,
                           source_id, source_chat_id, source_message_id, source_turn_id,
                           created_at, updated_at, confidence, expires_at, review_state,
                           state, supersedes_id, always_on
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                        params![
                            id,
                            kind,
                            destination_id,
                            text,
                            row.provenance_kind,
                            row.source_id,
                            row.source_chat_id,
                            row.source_message_id,
                            row.source_turn_id,
                            row.created_at,
                            row.updated_at,
                            row.confidence,
                            row.expires_at,
                            row.review_state,
                            row.state,
                            supersedes,
                            row.always_on,
                        ],
                    );
                }
                for row in documents.iter().filter(|r| r.scope_kind == kind && r.scope_id == source_id) {
                    if safe_id(&row.id, "document ID").is_err() {
                        continue;
                    }
                    let Ok(text) = normalize_memory_text(&row.normalized_text) else { continue };
                    let _result = connection.execute(
                        "INSERT OR IGNORE INTO memory_documents (
                           id, scope_kind, scope_id, kind, normalized_text,
                           source_chat_id, source_id, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            if remapped { derive(&row.id) } else { row.id.clone() },
                            kind,
                            destination_id,
                            row.kind,
                            text,
                            row.source_chat_id,
                            row.source_id,
                            row.updated_at,
                        ],
                    );
                }
                mark(&key, self.now())?;
            }
            Ok(())
        })();
        // A locked or corrupt legacy file degrades to a skipped source and self-heals next open.
        drop(result);
        Ok(())
    }

    /// `put(input)`: insert an approved fact, or return the active fact it duplicates.
    pub fn put(&self, input: MemoryFactInput) -> Result<MemoryFact, MemoryError> {
        safe_id(&input.scope.id, "scope")?;
        let text = normalize_memory_text(&input.text)?;
        let provenance = validate_provenance(&input.provenance)?;
        let confidence = input.confidence.unwrap_or(1.0);
        if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
            return Err(MemoryError::Validation("Memory confidence must be between 0 and 1."));
        }
        if let Some(supersedes) = &input.supersedes_id {
            safe_id(supersedes, "superseded fact")?;
        }
        let id = input.id.clone().unwrap_or_else(|| format!("memory-{}", uuid::Uuid::new_v4()));
        safe_id(&id, "fact ID")?;
        let created = self.with_connection(|db| {
            let tx = self.begin_write(db)?;
            let now = self.now();
            if let Some(expires_at) = input.expires_at
                && expires_at <= now
            {
                return Err(MemoryError::Validation("Memory expiry must be a future millisecond timestamp."));
            }
            let supersedes = input.supersedes_id.as_deref();
            let prior = match supersedes {
                Some(prior_id) => tx
                    .query_row(
                        "SELECT * FROM memory_facts WHERE id = ?1 AND scope_kind = ?2 AND scope_id = ?3 AND state = 'active'",
                        params![prior_id, input.scope.kind, input.scope.id],
                        fact_from_row,
                    )
                    .optional()?,
                None => None,
            };
            if supersedes.is_some() && prior.is_none() {
                return Err(MemoryError::Validation("The superseded memory fact is unavailable in this scope."));
            }
            let existing = tx
                .query_row(
                    "SELECT * FROM memory_facts
                     WHERE scope_kind = ?1 AND scope_id = ?2 AND normalized_text = ?3 AND state = 'active'",
                    params![input.scope.kind, input.scope.id, text],
                    fact_from_row,
                )
                .optional()?;
            let existing_expired = existing.as_ref().is_some_and(|f| f.expires_at.is_some_and(|e| e <= now));
            if let Some(existing) = &existing
                && !existing_expired
                && supersedes.is_none()
            {
                tx.commit()?;
                return Ok(existing.clone());
            }
            if let Some(existing) = &existing
                && !existing_expired
                && supersedes != Some(existing.id.as_str())
            {
                return Err(MemoryError::Validation("The replacement duplicates another active fact in this scope."));
            }
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM memory_facts
                 WHERE scope_kind = ?1 AND scope_id = ?2 AND state = 'active'
                   AND (expires_at IS NULL OR expires_at > ?3)
                   AND (?4 IS NULL OR id <> ?4)",
                params![input.scope.kind, input.scope.id, now, supersedes],
                |row| row.get(0),
            )?;
            if count as usize >= MAX_SCOPE_FACTS {
                return Err(MemoryError::Validation("This memory scope is full."));
            }
            if input.always_on {
                let always_on: i64 = tx.query_row(
                    "SELECT count(*) FROM memory_facts
                     WHERE scope_kind = ?1 AND scope_id = ?2 AND state = 'active' AND always_on = 1
                       AND (expires_at IS NULL OR expires_at > ?3)
                       AND (?4 IS NULL OR id <> ?4)",
                    params![input.scope.kind, input.scope.id, now, supersedes],
                    |row| row.get(0),
                )?;
                if always_on >= MAX_ALWAYS_ON {
                    return Err(MemoryError::Validation(
                        "This memory scope already has the maximum always-on facts.",
                    ));
                }
            }
            if let Some(existing) = &existing
                && existing_expired
            {
                tx.execute(
                    "UPDATE memory_facts SET state = 'superseded', updated_at = ?1
                     WHERE id = ?2 AND scope_kind = ?3 AND scope_id = ?4 AND normalized_text = ?5
                       AND state = 'active' AND expires_at <= ?1",
                    params![now, existing.id, input.scope.kind, input.scope.id, text],
                )?;
            }
            if let Some(supersedes) = supersedes {
                tx.execute(
                    "UPDATE memory_facts SET state = 'superseded', updated_at = ?1 WHERE id = ?2",
                    params![now, supersedes],
                )?;
            }
            let (provenance_kind, source_id, source_chat_id, source_message_id, source_turn_id) = match &provenance {
                MemoryProvenance::UserEdit { source_id } => {
                    ("user_edit", Some(source_id.clone()), None, None, None)
                }
                MemoryProvenance::ChatMessage { chat_id, message_id } => {
                    ("chat_message", None, Some(chat_id.clone()), Some(message_id.clone()), None)
                }
                MemoryProvenance::ModelProposal { chat_id, turn_id, anchor_message_id } => (
                    "chat_message",
                    None,
                    Some(chat_id.clone()),
                    Some(anchor_message_id.clone()),
                    Some(turn_id.clone()),
                ),
            };
            tx.execute(
                "INSERT INTO memory_facts (
                   id, scope_kind, scope_id, normalized_text, provenance_kind,
                   source_id, source_chat_id, source_message_id, source_turn_id, created_at, updated_at,
                   confidence, expires_at, review_state, state, supersedes_id, always_on
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11, ?12, 'approved', 'active', ?13, ?14)",
                params![
                    id,
                    input.scope.kind,
                    input.scope.id,
                    text,
                    provenance_kind,
                    source_id,
                    source_chat_id,
                    source_message_id,
                    source_turn_id,
                    now,
                    confidence,
                    input.expires_at,
                    supersedes,
                    i64::from(input.always_on),
                ],
            )?;
            let fact = tx.query_row("SELECT * FROM memory_facts WHERE id = ?1", params![id], fact_from_row)?;
            tx.commit()?;
            Ok(fact)
        })?;
        self.repair_private_modes();
        Ok(created)
    }

    /// `alwaysOn(scope, limit = 6)`.
    pub fn always_on(&self, scope: &MemoryScope, limit: i64) -> Result<Vec<MemoryFact>, MemoryError> {
        safe_id(&scope.id, "scope")?;
        let capped = limit.clamp(0, MAX_ALWAYS_ON);
        self.with_connection(|db| {
            let mut statement = db.prepare(
                "SELECT * FROM memory_facts
                 WHERE scope_kind = ?1 AND scope_id = ?2 AND state = 'active' AND always_on = 1
                   AND (expires_at IS NULL OR expires_at > ?3)
                 ORDER BY updated_at DESC, id ASC LIMIT ?4",
            )?;
            let rows = statement.query_map(params![scope.kind, scope.id, self.now(), capped], fact_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// `search(scope, query, limit = 8)`.
    pub fn search(&self, scope: &MemoryScope, query: &str, limit: i64) -> Result<Vec<MemorySearchResult>, MemoryError> {
        safe_id(&scope.id, "scope")?;
        let Some(matched) = fts_query(query) else { return Ok(Vec::new()) };
        let capped = limit.clamp(1, 8);
        self.with_connection(|db| {
            let mut statement = db.prepare(
                "SELECT memory_facts.*, bm25(memory_facts_fts) AS rank
                 FROM memory_facts_fts
                 JOIN memory_facts ON memory_facts.rowid = memory_facts_fts.rowid
                 WHERE memory_facts_fts MATCH ?1
                   AND memory_facts.scope_kind = ?2 AND memory_facts.scope_id = ?3
                   AND memory_facts.state = 'active'
                   AND (memory_facts.expires_at IS NULL OR memory_facts.expires_at > ?4)
                 ORDER BY rank ASC, memory_facts.updated_at DESC, memory_facts.id ASC
                 LIMIT ?5",
            )?;
            let rows = statement.query_map(params![matched, scope.kind, scope.id, self.now(), capped], |row| {
                let fact = fact_from_row(row)?;
                Ok(MemorySearchResult { citation: format!("memory:{}", fact.id), rank: row.get("rank")?, fact })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// `recall(scope, query, limit = 8)`: facts first, then transcript and artifact metadata.
    pub fn recall(&self, scope: &MemoryScope, query: &str, limit: i64) -> Result<Vec<MemoryRecallResult>, MemoryError> {
        safe_id(&scope.id, "scope")?;
        let Some(matched) = fts_query(query) else { return Ok(Vec::new()) };
        let capped = limit.clamp(1, 8);
        let facts = self.search(scope, query, capped)?;
        let mut out: Vec<MemoryRecallResult> = facts
            .iter()
            .map(|f| MemoryRecallResult {
                kind: "fact".into(),
                text: f.fact.text.clone(),
                citation: f.citation.clone(),
                rank: f.rank,
            })
            .collect();
        if out.len() as i64 >= capped {
            return Ok(out);
        }
        let remaining = capped - out.len() as i64;
        self.with_connection(|db| {
            let mut statement = db.prepare(
                "SELECT memory_documents.*, bm25(memory_documents_fts) AS rank
                 FROM memory_documents_fts
                 JOIN memory_documents ON memory_documents.rowid = memory_documents_fts.rowid
                 WHERE memory_documents_fts MATCH ?1
                   AND memory_documents.scope_kind = ?2 AND memory_documents.scope_id = ?3
                 ORDER BY rank ASC, memory_documents.updated_at DESC, memory_documents.id ASC
                 LIMIT ?4",
            )?;
            let rows = statement.query_map(params![matched, scope.kind, scope.id, remaining], |row| {
                let kind: String = row.get("kind")?;
                let chat: String = row.get("source_chat_id")?;
                let source: String = row.get("source_id")?;
                Ok(MemoryRecallResult {
                    citation: format!("{kind}:{chat}/{source}"),
                    kind,
                    text: row.get("normalized_text")?,
                    rank: row.get("rank")?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// `list(scope)`: every fact in the scope, active first, newest first.
    pub fn list(&self, scope: &MemoryScope) -> Result<Vec<MemoryFact>, MemoryError> {
        safe_id(&scope.id, "scope")?;
        self.with_connection(|db| {
            let mut statement = db.prepare(
                "SELECT * FROM memory_facts WHERE scope_kind = ?1 AND scope_id = ?2
                 ORDER BY state ASC, updated_at DESC, id ASC",
            )?;
            let rows = statement.query_map(params![scope.kind, scope.id], fact_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// `remove(scope, id)`: delete one fact and unlink its replacements.
    pub fn remove(&self, scope: &MemoryScope, id: &str) -> Result<bool, MemoryError> {
        safe_id(&scope.id, "scope")?;
        safe_id(id, "fact ID")?;
        let removed = self.with_connection(|db| {
            let tx = self.begin_write(db)?;
            tx.execute(
                "UPDATE memory_facts SET supersedes_id = NULL
                 WHERE supersedes_id IN (
                   SELECT id FROM memory_facts WHERE id = ?1 AND scope_kind = ?2 AND scope_id = ?3
                 )",
                params![id, scope.kind, scope.id],
            )?;
            let removed = tx.execute(
                "DELETE FROM memory_facts WHERE id = ?1 AND scope_kind = ?2 AND scope_id = ?3",
                params![id, scope.kind, scope.id],
            )? == 1;
            tx.commit()?;
            Ok(removed)
        })?;
        self.repair_private_modes();
        Ok(removed)
    }

    /// `replaceChatMetadata(scope, chatId, documents)`.
    pub fn replace_chat_metadata<T: std::borrow::Borrow<MemoryMetadataInput>>(
        &self,
        scope: &MemoryScope,
        chat_id: &str,
        documents: &[T],
    ) -> Result<MemoryIndexResult, MemoryError> {
        safe_id(&scope.id, "scope")?;
        safe_id(chat_id, "source chat")?;
        let prepared = self.prepare_documents(chat_id, documents);
        let cache_key = format!("{}\0{}\0{chat_id}", scope.kind, scope.id);
        // A turn that changed no row skips the chmod round trip.
        let mut mutated = false;
        let result = self.with_connection(|db| {
            let tx = self.begin_write(db)?;
            let now = self.now();
            let data_version: i64 = tx.query_row("PRAGMA data_version", [], |row| row.get(0))?;
            {
                let mut version = self.data_version.lock().unwrap_or_else(PoisonError::into_inner);
                if *version != Some(data_version) {
                    self.document_cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
                    *version = Some(data_version);
                }
            }
            let mut stored = self
                .document_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&cache_key)
                .unwrap_or_default();
            if stored.is_empty() {
                let mut statement = tx.prepare(
                    "SELECT id, kind, normalized_text, source_id, updated_at
                     FROM memory_documents
                     WHERE scope_kind = ?1 AND scope_id = ?2 AND source_chat_id = ?3",
                )?;
                let rows = statement.query_map(params![scope.kind, scope.id, chat_id], |row| {
                    Ok(StoredDocument {
                        id: row.get("id")?,
                        kind: row.get("kind")?,
                        normalized_text: row.get("normalized_text")?,
                        source_id: row.get("source_id")?,
                        updated_at: row.get("updated_at")?,
                    })
                })?;
                for row in rows {
                    let row = row?;
                    stored.insert(row.id.clone(), row);
                }
            }
            let mut seen = HashSet::new();
            let mut unchanged = 0usize;
            let mut to_delete: Vec<String> = Vec::new();
            let mut to_insert: Vec<(Arc<MemoryMetadataInput>, i64)> = Vec::new();
            for document in &prepared {
                let previous = stored.get(&document.id);
                let updated_at = now
                    .min(document.created_at.unwrap_or(now))
                    .min(previous.map_or(now, |p| p.updated_at));
                if !seen.insert(document.id.clone()) {
                    to_insert.push((document.clone(), updated_at));
                    continue;
                }
                if let Some(previous) = previous
                    && previous.kind == document.kind
                    && previous.normalized_text == document.text
                    && previous.source_id == document.source_id
                    && previous.updated_at == updated_at
                {
                    unchanged += 1;
                    continue;
                }
                if previous.is_some() {
                    to_delete.push(document.id.clone());
                }
                to_insert.push((document.clone(), updated_at));
            }
            for id in stored.keys() {
                if !seen.contains(id) {
                    to_delete.push(id.clone());
                }
            }
            for id in &to_delete {
                if tx.execute(
                    "DELETE FROM memory_documents WHERE id = ?1 AND scope_kind = ?2 AND scope_id = ?3 AND source_chat_id = ?4",
                    params![id, scope.kind, scope.id, chat_id],
                )? > 0
                {
                    mutated = true;
                }
            }
            let existing: i64 = tx.query_row(
                "SELECT count(*) FROM memory_documents WHERE scope_kind = ?1 AND scope_id = ?2",
                params![scope.kind, scope.id],
                |row| row.get(0),
            )?;
            let other_chats = (existing as usize).saturating_sub(unchanged);
            let excess = (other_chats + prepared.len()).saturating_sub(MAX_SCOPE_DOCUMENTS);
            let evicted = if excess > 0 {
                tx.execute(
                    "DELETE FROM memory_documents WHERE rowid IN (
                       SELECT rowid FROM memory_documents
                       WHERE scope_kind = ?1 AND scope_id = ?2 AND source_chat_id <> ?3
                       ORDER BY updated_at ASC, source_chat_id ASC, id ASC LIMIT ?4
                     )",
                    params![scope.kind, scope.id, chat_id, i64::try_from(excess).unwrap_or(i64::MAX)],
                )?
            } else {
                0
            };
            if evicted > 0 {
                mutated = true;
            }
            let at_capacity = other_chats.saturating_sub(evicted) + prepared.len() >= MAX_SCOPE_DOCUMENTS;
            for (document, updated_at) in &to_insert {
                tx.execute(
                    "INSERT INTO memory_documents (
                       id, scope_kind, scope_id, kind, normalized_text, source_chat_id, source_id, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        document.id,
                        scope.kind,
                        scope.id,
                        document.kind,
                        document.text,
                        chat_id,
                        document.source_id,
                        updated_at,
                    ],
                )?;
                mutated = true;
            }
            tx.commit()?;
            for id in &to_delete {
                stored.remove(id);
            }
            for (document, updated_at) in &to_insert {
                stored.insert(
                    document.id.clone(),
                    StoredDocument {
                        id: document.id.clone(),
                        kind: document.kind.clone(),
                        normalized_text: document.text.clone(),
                        source_id: document.source_id.clone(),
                        updated_at: *updated_at,
                    },
                );
            }
            {
                let mut cache = self.document_cache.lock().unwrap_or_else(PoisonError::into_inner);
                if evicted > 0 {
                    cache.clear();
                } else {
                    cache.insert(cache_key, stored);
                }
                while cache.len() > MAX_PREPARED_CHAT_CACHES {
                    let Some(oldest) = cache.keys().next().cloned() else { break };
                    cache.remove(&oldest);
                }
            }
            Ok(MemoryIndexResult {
                accepted: prepared.len(),
                rejected: documents.len() - prepared.len(),
                evicted,
                at_capacity,
            })
        })?;
        if mutated {
            self.repair_private_modes();
        }
        Ok(result)
    }

    fn prepare_documents<T: std::borrow::Borrow<MemoryMetadataInput>>(
        &self,
        chat_id: &str,
        documents: &[T],
    ) -> Vec<Arc<MemoryMetadataInput>> {
        let mut prepared = Vec::new();
        let start = documents.len().saturating_sub(MAX_CHAT_DOCUMENTS);
        let mut cache = self.prepared.lock().unwrap_or_else(PoisonError::into_inner);
        let chat = cache.entry(chat_id.to_owned()).or_default();
        for document in &documents[start..] {
            let document = document.borrow();
            if document.chat_id != chat_id || (document.kind != "transcript" && document.kind != "artifact") {
                continue;
            }
            if document.created_at.is_some_and(|c| c < 0) {
                continue;
            }
            if let Some(cached) = chat.get(&document.id)
                && cached.kind == document.kind
                && cached.source_id == document.source_id
                && cached.raw_text == document.text
                && cached.created_at == document.created_at
                && let Some(item) = &cached.item
            {
                prepared.push(item.clone());
                continue;
            }
            match safe_id(&document.id, "document ID")
                .and_then(|()| safe_id(&document.source_id, "document source"))
                .and_then(|()| normalize_memory_text(&document.text))
            {
                Ok(text) => {
                    let item = Arc::new(MemoryMetadataInput { text, ..document.clone() });
                    chat.insert(
                        document.id.clone(),
                        PreparedDocument {
                            kind: document.kind.clone(),
                            source_id: document.source_id.clone(),
                            raw_text: document.text.clone(),
                            created_at: document.created_at,
                            item: Some(item.clone()),
                        },
                    );
                    prepared.push(item);
                }
                Err(_) => {
                    if safe_id(&document.id, "document ID").is_ok()
                        && safe_id(&document.source_id, "document source").is_ok()
                        && document.text.encode_utf16().count() <= crate::store::MAX_FACT_CHARS * 4
                    {
                        chat.insert(
                            document.id.clone(),
                            PreparedDocument {
                                kind: document.kind.clone(),
                                source_id: document.source_id.clone(),
                                raw_text: document.text.clone(),
                                created_at: document.created_at,
                                item: None,
                            },
                        );
                    }
                }
            }
        }
        if chat.len() > MAX_CHAT_DOCUMENTS + 64 {
            let live: HashSet<&str> = documents[start..].iter().map(|d| d.borrow().id.as_str()).collect();
            chat.retain(|id, _| live.contains(id.as_str()));
        }
        while cache.len() > MAX_PREPARED_CHAT_CACHES {
            let Some(oldest) = cache.keys().next().cloned() else { break };
            cache.remove(&oldest);
        }
        prepared
    }

    /// `deleteSourceChatDocuments(chatId)`: drop a chat's index but keep the facts it saved.
    pub fn delete_source_chat_documents(&self, chat_id: &str) -> Result<(), MemoryError> {
        safe_id(chat_id, "source chat")?;
        self.with_connection(|db| {
            db.execute("DELETE FROM memory_documents WHERE source_chat_id = ?1", params![chat_id])?;
            Ok(())
        })?;
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id);
        self.document_cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.repair_private_modes();
        Ok(())
    }

    /// `deleteSourceChat(chatId, scope?)`: delete the facts and index a chat left behind.
    pub fn delete_source_chat(&self, chat_id: &str, scope: Option<&MemoryScope>) -> Result<usize, MemoryError> {
        safe_id(chat_id, "source chat")?;
        if let Some(scope) = scope {
            safe_id(&scope.id, "scope")?;
        }
        let removed = self.with_connection(|db| {
            let tx = self.begin_write(db)?;
            let (sql_scope, args): (&str, Vec<&dyn rusqlite::ToSql>) = match scope {
                Some(scope) => (" AND scope_kind = ?2 AND scope_id = ?3", vec![&scope.kind, &scope.id]),
                None => ("", Vec::new()),
            };
            let mut links = String::from(
                "UPDATE memory_facts SET supersedes_id = NULL
                 WHERE supersedes_id IN (
                   SELECT id FROM memory_facts WHERE provenance_kind = 'chat_message' AND source_chat_id = ?1",
            );
            links.push_str(sql_scope);
            links.push(')');
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&chat_id];
            params_vec.extend(args.iter().copied());
            tx.execute(&links, params_vec.as_slice())?;
            let mut delete_facts =
                String::from("DELETE FROM memory_facts WHERE provenance_kind = 'chat_message' AND source_chat_id = ?1");
            delete_facts.push_str(sql_scope);
            let removed = tx.execute(&delete_facts, params_vec.as_slice())?;
            let mut delete_documents = String::from("DELETE FROM memory_documents WHERE source_chat_id = ?1");
            delete_documents.push_str(sql_scope);
            tx.execute(&delete_documents, params_vec.as_slice())?;
            tx.commit()?;
            Ok(removed)
        })?;
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id);
        self.document_cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.repair_private_modes();
        Ok(removed)
    }

    /// `moveScope(from, to)`: move everything in one scope to another.
    pub fn move_scope(&self, from: &MemoryScope, to: &MemoryScope) -> Result<(usize, usize), MemoryError> {
        safe_id(&from.id, "scope")?;
        safe_id(&to.id, "scope")?;
        if from.kind != to.kind {
            return Err(MemoryError::Validation("Memory can only move between scopes of one kind."));
        }
        if from.id == to.id {
            return Ok((0, 0));
        }
        let moved = self.with_connection(|db| {
            let tx = self.begin_write(db)?;
            let now = self.now();
            tx.execute(
                "UPDATE memory_facts SET state = 'superseded', updated_at = ?1
                 WHERE scope_kind = ?2 AND scope_id = ?3 AND state = 'active'
                   AND expires_at IS NOT NULL AND expires_at <= ?1
                   AND normalized_text IN (
                     SELECT normalized_text FROM memory_facts
                     WHERE scope_kind = ?4 AND scope_id = ?5 AND state = 'active'
                   )",
                params![now, to.kind, to.id, from.kind, from.id],
            )?;
            let duplicates = "SELECT source.id FROM memory_facts AS source
                 JOIN memory_facts AS target
                   ON target.scope_kind = source.scope_kind AND target.scope_id = ?1
                   AND target.normalized_text = source.normalized_text AND target.state = 'active'
                 WHERE source.scope_kind = ?2 AND source.scope_id = ?3 AND source.state = 'active'";
            tx.execute(
                &format!("UPDATE memory_facts SET supersedes_id = NULL WHERE supersedes_id IN ({duplicates})"),
                params![to.id, from.kind, from.id],
            )?;
            tx.execute(
                &format!("DELETE FROM memory_facts WHERE id IN ({duplicates})"),
                params![to.id, from.kind, from.id],
            )?;
            let facts = tx.execute(
                "UPDATE memory_facts SET scope_id = ?1 WHERE scope_kind = ?2 AND scope_id = ?3",
                params![to.id, from.kind, from.id],
            )?;
            let documents = tx.execute(
                "UPDATE memory_documents SET scope_id = ?1 WHERE scope_kind = ?2 AND scope_id = ?3",
                params![to.id, from.kind, from.id],
            )?;
            tx.commit()?;
            Ok((facts, documents))
        })?;
        self.forget_cached_documents();
        self.repair_private_modes();
        Ok(moved)
    }

    /// `deleteScope(scope)`: delete every fact and document in the scope.
    pub fn delete_scope(&self, scope: &MemoryScope) -> Result<usize, MemoryError> {
        safe_id(&scope.id, "scope")?;
        let removed = self.with_connection(|db| {
            let tx = self.begin_write(db)?;
            tx.execute(
                "UPDATE memory_facts SET supersedes_id = NULL
                 WHERE supersedes_id IN (SELECT id FROM memory_facts WHERE scope_kind = ?1 AND scope_id = ?2)",
                params![scope.kind, scope.id],
            )?;
            let removed = tx.execute(
                "DELETE FROM memory_facts WHERE scope_kind = ?1 AND scope_id = ?2",
                params![scope.kind, scope.id],
            )?;
            tx.execute(
                "DELETE FROM memory_documents WHERE scope_kind = ?1 AND scope_id = ?2",
                params![scope.kind, scope.id],
            )?;
            tx.commit()?;
            Ok(removed)
        })?;
        self.forget_cached_documents();
        self.repair_private_modes();
        Ok(removed)
    }

    /// Release cached SQLite pager memory on an already-open connection (`PRAGMA shrink_memory`).
    /// Never opens a lazily unopened or closed database.
    pub fn shrink_memory(&self) {
        let guard = self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(connection) = guard.as_ref() {
            aiden_fs::sqlite::shrink_sqlite_memory(connection);
        }
    }

    /// `close()`: flush the WAL, reclaim pages and drop the handle.
    pub fn close(&self) {
        self.forget_cached_documents();
        *self.data_version.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let mut guard = self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(connection) = guard.as_ref() {
            aiden_fs::sqlite::reclaim_sqlite_pages(connection);
        }
        *guard = None;
        self.repair_private_modes();
    }
}

fn validate_provenance(provenance: &MemoryProvenance) -> Result<MemoryProvenance, MemoryError> {
    match provenance {
        MemoryProvenance::UserEdit { source_id } => {
            safe_id(source_id, "source")?;
            Ok(provenance.clone())
        }
        MemoryProvenance::ChatMessage { chat_id, message_id } => {
            safe_id(chat_id, "source chat")?;
            safe_id(message_id, "source message")?;
            Ok(provenance.clone())
        }
        MemoryProvenance::ModelProposal { chat_id, turn_id, anchor_message_id } => {
            safe_id(chat_id, "source chat")?;
            safe_id(turn_id, "source turn")?;
            safe_id(anchor_message_id, "anchor message")?;
            Ok(provenance.clone())
        }
    }
}

fn fact_from_row(row: &Row<'_>) -> rusqlite::Result<MemoryFact> {
    let provenance_kind: String = row.get("provenance_kind")?;
    let source_turn: Option<String> = row.get("source_turn_id").ok().flatten();
    let provenance = if provenance_kind == "user_edit" {
        MemoryProvenance::UserEdit { source_id: row.get::<_, Option<String>>("source_id")?.unwrap_or_default() }
    } else if let Some(turn_id) = source_turn.filter(|t| !t.is_empty()) {
        MemoryProvenance::ModelProposal {
            chat_id: row.get::<_, Option<String>>("source_chat_id")?.unwrap_or_default(),
            turn_id,
            anchor_message_id: row.get::<_, Option<String>>("source_message_id")?.unwrap_or_default(),
        }
    } else {
        MemoryProvenance::ChatMessage {
            chat_id: row.get::<_, Option<String>>("source_chat_id")?.unwrap_or_default(),
            message_id: row.get::<_, Option<String>>("source_message_id")?.unwrap_or_default(),
        }
    };
    Ok(MemoryFact {
        id: row.get("id")?,
        scope_id: row.get("scope_id")?,
        text: row.get("normalized_text")?,
        provenance,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        confidence: row.get("confidence")?,
        expires_at: row.get("expires_at")?,
        state: row.get("state")?,
        supersedes_id: row.get("supersedes_id")?,
        always_on: row.get::<_, i64>("always_on")? == 1,
    })
}

struct LegacyFact {
    id: String,
    scope_kind: String,
    scope_id: String,
    normalized_text: String,
    provenance_kind: String,
    source_id: Option<String>,
    source_chat_id: Option<String>,
    source_message_id: Option<String>,
    source_turn_id: Option<String>,
    created_at: i64,
    updated_at: i64,
    confidence: f64,
    expires_at: Option<i64>,
    review_state: String,
    state: String,
    supersedes_id: Option<String>,
    always_on: i64,
}

fn legacy_fact_row(row: &Row<'_>) -> rusqlite::Result<LegacyFact> {
    Ok(LegacyFact {
        id: row.get(0)?,
        scope_kind: row.get(1)?,
        scope_id: row.get(2)?,
        normalized_text: row.get(3)?,
        provenance_kind: row.get(4)?,
        source_id: row.get(5)?,
        source_chat_id: row.get(6)?,
        source_message_id: row.get(7)?,
        source_turn_id: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
        confidence: row.get(11)?,
        expires_at: row.get(12)?,
        review_state: row.get(13)?,
        state: row.get(14)?,
        supersedes_id: row.get(15)?,
        always_on: row.get(16)?,
    })
}

struct LegacyDocument {
    id: String,
    scope_kind: String,
    scope_id: String,
    kind: String,
    normalized_text: String,
    source_chat_id: String,
    source_id: String,
    updated_at: i64,
}

fn legacy_document_row(row: &Row<'_>) -> rusqlite::Result<LegacyDocument> {
    Ok(LegacyDocument {
        id: row.get(0)?,
        scope_kind: row.get(1)?,
        scope_id: row.get(2)?,
        kind: row.get(3)?,
        normalized_text: row.get(4)?,
        source_chat_id: row.get(5)?,
        source_id: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn add_turn_column(connection: &Connection) -> Result<(), MemoryError> {
    let mut statement = connection.prepare("PRAGMA table_info(memory_facts)")?;
    let mut has_turn = false;
    let rows = statement.query_map([], |row| row.get::<_, String>("name"))?;
    for row in rows {
        if row? == "source_turn_id" {
            has_turn = true;
        }
    }
    drop(statement);
    if !has_turn {
        connection.execute_batch("ALTER TABLE memory_facts ADD COLUMN source_turn_id TEXT")?;
    }
    Ok(())
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    set_mode(path, 0o700)
}

fn private_file(path: &Path) -> std::io::Result<()> {
    if path.exists() { set_mode(path, 0o600) } else { Ok(()) }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aiden_core::FakeClock;

    use super::{MemoryFactInput, MemoryScope, MemoryStore};
    use crate::store::MemoryProvenance;

    #[test]
    fn put_deduplicates_active_text_and_lists_newest_first() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(temp.path(), Arc::new(FakeClock::new(1_000)));
        let scope = MemoryScope::workspace("ws");
        let first = store
            .put(MemoryFactInput {
                id: Some("a".into()),
                scope: scope.clone(),
                text: "Use pnpm.".into(),
                provenance: MemoryProvenance::UserEdit { source_id: "settings".into() },
                confidence: None,
                expires_at: None,
                supersedes_id: None,
                always_on: false,
            })
            .unwrap();
        let duplicate = store
            .put(MemoryFactInput {
                id: Some("b".into()),
                scope: scope.clone(),
                text: "Use pnpm.".into(),
                provenance: MemoryProvenance::UserEdit { source_id: "settings".into() },
                confidence: None,
                expires_at: None,
                supersedes_id: None,
                always_on: false,
            })
            .unwrap();
        assert_eq!(first, duplicate);
        assert_eq!(store.list(&scope).unwrap().len(), 1);
    }

    #[test]
    fn memory_store_applies_memory_caps_and_idle_shrink_without_creating_db() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(temp.path(), Arc::new(FakeClock::new(1_000)));
        // Idle shrink before first open must be a no-op and never create the database file.
        store.shrink_memory();
        assert!(!store.file().exists());

        let scope = MemoryScope::workspace("ws");
        store
            .put(MemoryFactInput {
                id: Some("f1".into()),
                scope: scope.clone(),
                text: "Prefer strict memory caps.".into(),
                provenance: MemoryProvenance::UserEdit { source_id: "settings".into() },
                confidence: None,
                expires_at: None,
                supersedes_id: None,
                always_on: false,
            })
            .unwrap();
        {
            let guard = store.connection.lock().unwrap();
            let conn = guard.as_ref().unwrap();
            let mmap: i64 = conn.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();
            let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
            assert_eq!(mmap, 0);
            assert_eq!(cache, aiden_fs::sqlite::SQLITE_CACHE_SIZE_KIB);
        }
        store.shrink_memory();
        assert_eq!(store.list(&scope).unwrap().len(), 1);
        store.close();
        store.shrink_memory();
    }
}
