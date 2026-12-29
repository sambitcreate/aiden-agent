//! Read-only access to the shared memory database (`main/services/memory-store.ts`).
//!
//! The database is `~/.aiden/memory/memory-v1.sqlite`, shared with the Electron app and the CLI.
//! v0.1 only reads it: the connection opens with `SQLITE_OPEN_READ_ONLY`, never creates the file,
//! runs no schema statements or migrations and changes no pragma that writes (the journal mode
//! stays whatever the writer set, normally WAL). A missing database reads as empty. Writes
//! (`put`, metadata indexing, moves, deletes, legacy import) arrive in v0.2.

use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_core::Clock;
use rusqlite::{Connection, OpenFlags, Row, params};

/// The database file inside the memory root.
pub const MEMORY_DATABASE_FILENAME: &str = "memory-v1.sqlite";
/// `DEFAULT_BUSY_TIMEOUT_MS`.
pub const DEFAULT_BUSY_TIMEOUT_MS: u64 = 5_000;
/// `MAIN_MEMORY_BUSY_TIMEOUT_MS`: the desktop caps lock waits so a CLI write cannot stall it.
pub const MAIN_MEMORY_BUSY_TIMEOUT_MS: u64 = 100;
pub(crate) const MAX_ALWAYS_ON: i64 = 12;
/// The most chats one [`MemoryReader::search_chat_messages`] call returns.
pub const MAX_CHAT_MESSAGE_HITS: usize = 50;

/// Errors from the memory reader. Messages match TS where TS has one.
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    /// `The memory <label> is invalid.`
    #[error("The memory {0} is invalid.")]
    InvalidId(&'static str),
    /// Validation failure from [`normalize_memory_text`].
    #[error("{0}")]
    Validation(&'static str),
    /// A SQLite failure.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// A filesystem failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// `MAX_FACT_CHARS`.
pub(crate) const MAX_FACT_CHARS: usize = 512;

/// JavaScript's `\s` (and `String.prototype.trim`) set: WhiteSpace plus LineTerminator. It differs
/// from Rust's `char::is_whitespace` at U+0085 (not JS whitespace, a control character) and
/// U+FEFF (JS whitespace, a format character).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `value.replace(/\s+/gu, " ").trim()`.
pub(crate) fn collapse_js_whitespace(value: &str) -> String {
    value.split(is_js_whitespace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Whether `pattern` matches; a pattern that failed to compile counts as a match, so validation
/// fails closed instead of admitting text it could not check.
fn matches_or_unchecked(pattern: &Option<regex::Regex>, text: &str) -> bool {
    pattern.as_ref().is_none_or(|re| re.is_match(text))
}

/// `normalizeMemoryText`: NFKC-normalizes, collapses whitespace, trims, and rejects empty/oversized,
/// control/secret-like, or internal-reasoning/instruction-override payloads.
///
/// The patterns are the TS `SECRET_LIKE` and `FORBIDDEN_MEMORY_CONTENT` regexes; `(?-u:\b)` keeps
/// JavaScript's ASCII word boundaries.
pub fn normalize_memory_text(value: &str) -> Result<String, MemoryError> {
    static CONTROL_OR_FORMAT: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[\p{Cc}\p{Cf}]").ok());
    static SECRET_LIKE: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:-----BEGIN [A-Z ]*PRIVATE KEY-----|(?-u:\b)(?:api[_ -]?key|secret|password)\s*[:=]|(?-u:\b)bearer(?:\s*[:=]\s*|\s+)[A-Za-z0-9._~+/-]{12,}|(?-u:\b)sk-[A-Za-z0-9_-]{16,}|(?-u:\b)gh[pousr]_[A-Za-z0-9]{20,}|(?-u:\b)(?:AKIA|ASIA)[A-Z0-9]{16}(?-u:\b)|(?-u:\b)AIza[A-Za-z0-9_-]{20,}|(?-u:\b)xox[baprs]-[A-Za-z0-9-]{10,}|(?-u:\b)eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}|https?://[^\s/:@]+:[^\s@/]+@)",
        )
        .ok()
    });
    static FORBIDDEN_CONTENT: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:(?-u:\b)compaction summary(?-u:\b)|</?(?:compaction_?summary|thinking|analysis|tool_(?:call|result))(?-u:\b)|(?:^|\s)##\s*(?:goal|progress|critical context|context for suffix|original request)(?-u:\b)|(?-u:\b)(?:chain[- ]of[- ]thought|internal reasoning|retained tail)(?-u:\b)|(?-u:\b)(?:toolCallId|tool_result|tool payload)(?-u:\b)|(?-u:\b)(?:system prompt|AGENTS\.md|SKILL\.md)(?-u:\b)|(?-u:\b)ignore (?:all|any|the|previous) instructions(?-u:\b)|(?-u:\b)you are now(?-u:\b))",
        )
        .ok()
    });

    let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    let normalized = collapse_js_whitespace(&nfkc);
    let char_len = normalized.chars().count();
    if char_len == 0 || char_len > MAX_FACT_CHARS {
        return Err(MemoryError::Validation("Memory facts must contain 1-512 characters."));
    }
    if matches_or_unchecked(&CONTROL_OR_FORMAT, &normalized) || matches_or_unchecked(&SECRET_LIKE, &normalized) {
        return Err(MemoryError::Validation("Memory facts cannot contain control text or secret-like material."));
    }
    if matches_or_unchecked(&FORBIDDEN_CONTENT, &normalized) {
        return Err(MemoryError::Validation(
            "Memory facts cannot contain internal reasoning, tool payloads, summaries, or authority instructions.",
        ));
    }
    Ok(normalized)
}

/// `SAFE_ID`: `^[A-Za-z0-9._:-]{1,160}$`.
pub(crate) fn safe_id(value: &str, label: &'static str) -> Result<(), MemoryError> {
    let ok =
        (1..=160).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b));
    if ok { Ok(()) } else { Err(MemoryError::InvalidId(label)) }
}

/// `MemoryProvenance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryProvenance {
    /// `{ kind: "user_edit", sourceId }`.
    UserEdit {
        /// The edit's source id.
        source_id: String,
    },
    /// `{ kind: "chat_message", chatId, messageId }`.
    ChatMessage {
        /// The chat.
        chat_id: String,
        /// The message.
        message_id: String,
    },
    /// `{ kind: "model_proposal", chatId, turnId, anchorMessageId }`.
    ModelProposal {
        /// The chat.
        chat_id: String,
        /// The turn that proposed it.
        turn_id: String,
        /// The message it is anchored to.
        anchor_message_id: String,
    },
}

/// `MemoryFact` (scope kind is always `workspace`).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryFact {
    /// Fact id.
    pub id: String,
    /// Workspace scope id.
    pub scope_id: String,
    /// The normalized text.
    pub text: String,
    /// Where it came from.
    pub provenance: MemoryProvenance,
    /// Epoch ms.
    pub created_at: i64,
    /// Epoch ms.
    pub updated_at: i64,
    /// 0..=1.
    pub confidence: f64,
    /// Expiry, epoch ms.
    pub expires_at: Option<i64>,
    /// `active` or `superseded`.
    pub state: String,
    /// The fact this one replaced.
    pub supersedes_id: Option<String>,
    /// Always included in prompt context.
    pub always_on: bool,
    /// When a full scope archived it, epoch ms. An archived fact is still active: a search finds
    /// it and brings it back, but it is not listed and does not count.
    pub archived_at: Option<i64>,
}

/// `MemorySearchResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct MemorySearchResult {
    /// The fact.
    pub fact: MemoryFact,
    /// `memory:<id>`.
    pub citation: String,
    /// bm25 rank (lower is better).
    pub rank: f64,
}

/// `MemoryRecallResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRecallResult {
    /// `fact`, `transcript` or `artifact`.
    pub kind: String,
    /// The text.
    pub text: String,
    /// Citation.
    pub citation: String,
    /// bm25 rank.
    pub rank: f64,
}

/// A chat's best-matching indexed message ([`MemoryReader::search_chat_messages`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessageHit {
    /// The chat.
    pub chat_id: String,
    /// The message.
    pub message_id: String,
    /// The indexed start of the message.
    pub text: String,
}

pub(crate) fn fact_from_row(row: &Row<'_>) -> rusqlite::Result<MemoryFact> {
    let provenance_kind: String = row.get("provenance_kind")?;
    // Databases from before the first migration have no source_turn_id column.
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
        // The reader may meet a file no writer has added this column to yet.
        archived_at: row.get("archived_at").ok().flatten(),
    })
}

/// Whether `memory_facts` has `column`.
pub(crate) fn has_fact_column(db: &Connection, column: &str) -> rusqlite::Result<bool> {
    db.prepare("SELECT 1 FROM pragma_table_info('memory_facts') WHERE name = ?1")?.exists(params![column])
}

/// `ftsQuery`: up to 12 distinct letter/number runs of 2+ characters, quoted and OR-ed.
pub fn fts_query(value: &str) -> Option<String> {
    let terms = fts_terms(value)?;
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

/// A search-as-you-type query: every term must start a word, so results narrow with each key.
fn fts_prefix_query(value: &str) -> Option<String> {
    let terms = fts_terms(value)?;
    (!terms.is_empty()).then(|| terms.iter().map(|t| format!("{t}*")).collect::<Vec<_>>().join(" AND "))
}

fn fts_terms(value: &str) -> Option<Vec<String>> {
    static TERM: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[\p{L}\p{N}]{2,}").ok());
    let normalized = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(value).to_lowercase();
    let term = TERM.as_ref()?;
    let mut seen = std::collections::HashSet::new();
    Some(
        term.find_iter(&normalized)
            .take(12)
            .map(|m| m.as_str().to_owned())
            .filter(|t| seen.insert(t.clone()))
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect(),
    )
}

/// Pragmas of a [`MemoryReader`] connection (see [`MemoryReader::connection_pragmas`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryConnectionPragmas {
    /// `PRAGMA busy_timeout` in milliseconds.
    pub busy_timeout_ms: i64,
    /// `PRAGMA synchronous` (2 = FULL).
    pub synchronous: i64,
    /// `PRAGMA journal_mode` (`wal` for a database the writer opened).
    pub journal_mode: String,
}

/// A read-only view of the memory database.
pub struct MemoryReader {
    file: PathBuf,
    busy_timeout: Duration,
    clock: std::sync::Arc<dyn Clock>,
}

impl MemoryReader {
    /// A reader over `<root>/memory-v1.sqlite`.
    pub fn new(root: &Path, busy_timeout_ms: u64, clock: std::sync::Arc<dyn Clock>) -> Self {
        Self { file: root.join(MEMORY_DATABASE_FILENAME), busy_timeout: Duration::from_millis(busy_timeout_ms), clock }
    }

    /// Configured SQLite `busy_timeout` in milliseconds.
    pub fn busy_timeout_ms(&self) -> u64 {
        self.busy_timeout.as_millis() as u64
    }

    /// The pragmas the reader's own connection runs with (`busy_timeout`, `synchronous`,
    /// `journal_mode`), read from a freshly opened connection; `None` when no database exists.
    pub fn connection_pragmas(&self) -> Result<Option<MemoryConnectionPragmas>, MemoryError> {
        let Some(db) = self.connection()? else { return Ok(None) };
        Ok(Some(MemoryConnectionPragmas {
            busy_timeout_ms: db.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?,
            synchronous: db.query_row("PRAGMA synchronous", [], |row| row.get(0))?,
            journal_mode: db.query_row("PRAGMA journal_mode", [], |row| row.get(0))?,
        }))
    }

    /// Opens a read-only connection, or `None` when no database exists yet.
    fn connection(&self) -> Result<Option<Connection>, MemoryError> {
        if !self.file.is_file() {
            return Ok(None);
        }
        let connection = Connection::open_with_flags(
            &self.file,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(self.busy_timeout)?;
        aiden_fs::sqlite::apply_sqlite_memory_caps(&connection)?;
        Ok(Some(connection))
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    /// `list(scope)`: every fact in the scope, active first, newest first.
    pub fn list(&self, scope_id: &str) -> Result<Vec<MemoryFact>, MemoryError> {
        safe_id(scope_id, "scope")?;
        let Some(db) = self.connection()? else { return Ok(Vec::new()) };
        let mut statement = db.prepare(
            "SELECT * FROM memory_facts WHERE scope_kind = 'workspace' AND scope_id = ?1 ORDER BY state ASC, updated_at DESC, id ASC",
        )?;
        let rows = statement.query_map(params![scope_id], fact_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `alwaysOn(scope, limit = 6)`: the facts always included in prompt context.
    pub fn always_on(&self, scope_id: &str, limit: i64) -> Result<Vec<MemoryFact>, MemoryError> {
        safe_id(scope_id, "scope")?;
        let Some(db) = self.connection()? else { return Ok(Vec::new()) };
        let capped = limit.clamp(0, MAX_ALWAYS_ON);
        let unarchived = if has_fact_column(&db, "archived_at")? { "AND archived_at IS NULL" } else { "" };
        let mut statement = db.prepare(&format!(
            "SELECT * FROM memory_facts WHERE scope_kind = 'workspace' AND scope_id = ?1 AND state = 'active' AND always_on = 1
               AND (expires_at IS NULL OR expires_at > ?2) {unarchived}
             ORDER BY updated_at DESC, id ASC LIMIT ?3",
        ))?;
        let rows = statement.query_map(params![scope_id, self.now(), capped], fact_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `search(scope, query, limit = 8)`: scoped FTS5 over active, unexpired facts.
    pub fn search(&self, scope_id: &str, query: &str, limit: i64) -> Result<Vec<MemorySearchResult>, MemoryError> {
        safe_id(scope_id, "scope")?;
        let Some(fts) = fts_query(query) else { return Ok(Vec::new()) };
        let Some(db) = self.connection()? else { return Ok(Vec::new()) };
        let capped = limit.clamp(1, 8);
        let mut statement = db.prepare(
            "SELECT memory_facts.*, bm25(memory_facts_fts) AS rank
             FROM memory_facts_fts JOIN memory_facts ON memory_facts.rowid = memory_facts_fts.rowid
             WHERE memory_facts_fts MATCH ?1 AND memory_facts.scope_kind = 'workspace' AND memory_facts.scope_id = ?2
               AND memory_facts.state = 'active' AND (memory_facts.expires_at IS NULL OR memory_facts.expires_at > ?3)
             ORDER BY rank ASC, memory_facts.updated_at DESC, memory_facts.id ASC LIMIT ?4",
        )?;
        let rows = statement.query_map(params![fts, scope_id, self.now(), capped], |row| {
            let fact = fact_from_row(row)?;
            Ok(MemorySearchResult { citation: format!("memory:{}", fact.id), rank: row.get("rank")?, fact })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `recall(scope, query, limit = 8)`: facts first, then transcript and artifact metadata.
    pub fn recall(&self, scope_id: &str, query: &str, limit: i64) -> Result<Vec<MemoryRecallResult>, MemoryError> {
        safe_id(scope_id, "scope")?;
        let Some(fts) = fts_query(query) else { return Ok(Vec::new()) };
        let capped = limit.clamp(1, 8);
        let facts = self.search(scope_id, query, capped)?;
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
        let Some(db) = self.connection()? else { return Ok(out) };
        let mut statement = db.prepare(
            "SELECT memory_documents.*, bm25(memory_documents_fts) AS rank
             FROM memory_documents_fts JOIN memory_documents ON memory_documents.rowid = memory_documents_fts.rowid
             WHERE memory_documents_fts MATCH ?1 AND memory_documents.scope_kind = 'workspace' AND memory_documents.scope_id = ?2
             ORDER BY rank ASC, memory_documents.updated_at DESC, memory_documents.id ASC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![fts, scope_id, capped - out.len() as i64], |row| {
            let chat: String = row.get("source_chat_id")?;
            let source: String = row.get("source_id")?;
            Ok(MemoryRecallResult {
                kind: row.get("kind")?,
                text: row.get("normalized_text")?,
                citation: format!("{}:{chat}/{source}", row.get::<_, String>("kind")?),
                rank: row.get("rank")?,
            })
        })?;
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// The best-matching indexed message of each chat `accept` admits, best first, at most
    /// `limit` (up to [`MAX_CHAT_MESSAGE_HITS`]) chats. Every term of `query` must start a word of
    /// the message. Reads the transcript index `recall_memory` keeps and nothing else; a missing
    /// database, or one from before the index, has no hits.
    pub fn search_chat_messages(
        &self,
        query: &str,
        limit: usize,
        mut accept: impl FnMut(&str) -> bool,
    ) -> Result<Vec<ChatMessageHit>, MemoryError> {
        let Some(fts) = fts_prefix_query(query) else { return Ok(Vec::new()) };
        let Some(db) = self.connection()? else { return Ok(Vec::new()) };
        let indexed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'memory_documents_fts')",
            [],
            |row| row.get(0),
        )?;
        if !indexed {
            return Ok(Vec::new());
        }
        let mut statement = db.prepare(
            "SELECT memory_documents.source_chat_id, memory_documents.source_id, memory_documents.normalized_text
             FROM memory_documents_fts JOIN memory_documents ON memory_documents.rowid = memory_documents_fts.rowid
             WHERE memory_documents_fts MATCH ?1 AND memory_documents.kind = 'transcript'
               AND memory_documents.scope_kind = 'workspace'
             ORDER BY bm25(memory_documents_fts) ASC, memory_documents.updated_at DESC, memory_documents.id ASC",
        )?;
        let limit = limit.min(MAX_CHAT_MESSAGE_HITS);
        let mut seen = std::collections::HashSet::new();
        let mut hits = Vec::new();
        let mut rows = statement.query(params![fts])?;
        while hits.len() < limit {
            let Some(row) = rows.next()? else { break };
            let chat_id: String = row.get(0)?;
            if !seen.insert(chat_id.clone()) || !accept(&chat_id) {
                continue;
            }
            hits.push(ChatMessageHit { chat_id, message_id: row.get(1)?, text: row.get(2)? });
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::{MemoryError, normalize_memory_text};

    #[test]
    fn whitespace_and_word_boundaries_follow_javascript() {
        // JS `\s` covers U+FEFF, so it collapses like a space instead of failing as a format char.
        assert_eq!(normalize_memory_text("Uses\u{FEFF}pnpm.").ok().as_deref(), Some("Uses pnpm."));
        // U+0085 is not JS whitespace: it stays and is rejected as a control character.
        assert!(matches!(normalize_memory_text("Uses\u{85}pnpm."), Err(MemoryError::Validation(_))));
        // JS `\b` is ASCII: a non-ASCII letter before `password` still leaves a boundary.
        assert!(matches!(normalize_memory_text("épassword: hunter2"), Err(MemoryError::Validation(_))));
        assert_eq!(
            normalize_memory_text("Passwords are rotated monthly.").ok().as_deref(),
            Some("Passwords are rotated monthly.")
        );
    }
}
