//! `SessionPort` (`pi-session-port.ts`): the run's model-context journal, a tree of entries
//! with a leaf pointer. D11: the Rust port persists to a Rust-owned `rust-runs/` document and
//! never writes Pi JSONL journals.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource};
use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::Value;
use aiden_pi_ai::{StopReason, Usage};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use aiden_agent_core::{AgentMessage, BranchSummaryMessage, CompactionSummaryMessage};

/// A journal failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SessionError(pub String);

/// One journal entry's payload.
#[allow(clippy::large_enum_variant, reason = "entries are stored whole")]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryKind {
    /// `message`.
    Message {
        /// The message.
        message: AgentMessage,
    },
    /// `compaction`.
    Compaction {
        /// The summary.
        summary: String,
        /// Messages kept verbatim after the summary.
        #[serde(rename = "retainedTail")]
        retained_tail: Vec<AgentMessage>,
        /// Context tokens before.
        #[serde(rename = "tokensBefore")]
        tokens_before: f64,
        /// Engine details (file lists).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        details: Option<Value>,
        /// Summary request usage.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    /// `branch_summary`.
    BranchSummary {
        /// The summary.
        summary: String,
        /// The entry the branch left from.
        #[serde(rename = "fromId")]
        from_id: String,
    },
    /// `custom`: host state, never model context.
    Custom {
        /// Namespace.
        #[serde(rename = "customType")]
        custom_type: String,
        /// Data.
        data: Value,
    },
}

/// One entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEntry {
    /// Entry id.
    pub id: String,
    /// Parent entry, `None` at the root.
    pub parent_id: Option<String>,
    /// Epoch ms.
    pub timestamp: f64,
    /// Payload.
    #[serde(flatten)]
    pub kind: EntryKind,
}

/// `appendCompaction` input.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionAppend {
    /// Entry id.
    pub id: String,
    /// Summary.
    pub summary: String,
    /// Retained tail.
    pub retained_tail: Vec<AgentMessage>,
    /// Tokens before.
    pub tokens_before: f64,
    /// Details.
    pub details: Option<Value>,
    /// Usage.
    pub usage: Option<Usage>,
}

/// `buildContext()`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionContext {
    /// Model context.
    pub messages: Vec<AgentMessage>,
}

/// `PiSessionPort`.
#[async_trait]
pub trait SessionPort: Send + Sync {
    /// Session id.
    fn session_id(&self) -> String;
    /// `appendMessage`.
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError>;
    /// `appendCompaction`.
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError>;
    /// `appendBranchSummary`.
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError>;
    /// `appendCustomEntry`.
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError>;
    /// `buildContext`.
    async fn build_context(&self) -> Result<SessionContext, SessionError>;
    /// `getBranch`: root to leaf.
    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError>;
    /// `getEntries`: every entry in append order.
    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError>;
    /// `getLeafId`.
    async fn leaf_id(&self) -> Result<Option<String>, SessionError>;
    /// `moveTo(id)`: `None` moves before the first entry.
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError>;
}

/// Assistant replies a compaction's retained tail drops.
fn kept_in_tail(message: &AgentMessage) -> bool {
    !matches!(message, AgentMessage::Assistant(a) if matches!(a.stop_reason, StopReason::Error | StopReason::Aborted | StopReason::Deferred))
}

/// `buildSessionContext`: the latest compaction on the branch, then what follows it.
pub fn build_context_entries(branch: &[SessionEntry]) -> Vec<AgentMessage> {
    let start = branch.iter().rposition(|e| matches!(e.kind, EntryKind::Compaction { .. }));
    let mut messages = Vec::new();
    let entries = match start {
        Some(index) => {
            if let Some(SessionEntry {
                kind: EntryKind::Compaction { summary, retained_tail, tokens_before, .. },
                timestamp,
                ..
            }) = branch.get(index)
            {
                messages.push(AgentMessage::CompactionSummary(CompactionSummaryMessage {
                    summary: summary.clone(),
                    tokens_before: *tokens_before,
                    timestamp: *timestamp,
                }));
                messages.extend(retained_tail.iter().filter(|m| kept_in_tail(m)).cloned());
            }
            &branch[index + 1..]
        }
        None => branch,
    };
    for entry in entries {
        match &entry.kind {
            EntryKind::Message { message } => messages.push(message.clone()),
            EntryKind::BranchSummary { summary, from_id } if !summary.is_empty() => {
                messages.push(AgentMessage::BranchSummary(BranchSummaryMessage {
                    summary: summary.clone(),
                    from_id: from_id.clone(),
                    timestamp: entry.timestamp,
                }));
            }
            _ => {}
        }
    }
    messages
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    entries: Vec<SessionEntry>,
    leaf_id: Option<String>,
}

impl Journal {
    fn branch(&self) -> Vec<SessionEntry> {
        let mut out = Vec::new();
        let mut cursor = self.leaf_id.clone();
        while let Some(id) = cursor {
            match self.entries.iter().find(|e| e.id == id) {
                Some(entry) => {
                    cursor = entry.parent_id.clone();
                    out.push(entry.clone());
                }
                None => break,
            }
        }
        out.reverse();
        out
    }

    fn append(&mut self, id: String, timestamp: f64, kind: EntryKind) -> String {
        self.entries.push(SessionEntry { id: id.clone(), parent_id: self.leaf_id.clone(), timestamp, kind });
        self.leaf_id = Some(id.clone());
        id
    }
}

/// An in-memory journal (tests, ephemeral runs).
pub struct MemorySession {
    id: String,
    journal: Mutex<Journal>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    persist: Option<DataStore<Value>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl MemorySession {
    /// An empty journal.
    pub fn new(id: impl Into<String>, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        Self { id: id.into(), journal: Mutex::new(Journal::default()), clock, ids, persist: None }
    }

    /// The `rust-runs/<id>.json` journal under `root` (D11), loading what is there.
    pub fn open_file(
        root: impl Into<PathBuf>,
        id: impl Into<String>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
    ) -> Result<Self, SessionError> {
        let id = id.into();
        let store = DataStore::at(
            format!("{id}.json"),
            Value::Null,
            root.into().join("rust-runs"),
            DataStoreOptions {
                file_mode: Some(0o600),
                clock: clock.clone(),
                ids: ids.clone(),
                ..DataStoreOptions::default()
            },
        );
        let loaded = store.load().map_err(|e| SessionError(e.to_string()))?;
        let journal = if loaded.is_null() {
            Journal::default()
        } else {
            aiden_json::from_value_ref(&loaded).map_err(|e| SessionError(e.to_string()))?
        };
        Ok(Self { id, journal: Mutex::new(journal), clock, ids, persist: Some(store) })
    }

    fn save(&self, journal: &Journal) -> Result<(), SessionError> {
        if let Some(store) = &self.persist {
            let value = aiden_json::to_value(journal).map_err(|e| SessionError(e.to_string()))?;
            store.save(value, &|| true).map_err(|e| SessionError(e.to_string()))?;
        }
        Ok(())
    }

    fn append(&self, kind: EntryKind, id: Option<String>) -> Result<String, SessionError> {
        let mut journal = lock(&self.journal);
        let mut next = journal.clone();
        // A requested id that is already taken (or none) gets a fresh journal id; entry ids
        // must stay unique for the parent chain.
        let id = match id.filter(|id| !next.entries.iter().any(|e| &e.id == id)) {
            Some(id) => id,
            None => loop {
                let candidate = self.ids.uuid();
                if !next.entries.iter().any(|e| e.id == candidate) {
                    break candidate;
                }
            },
        };
        let id = next.append(id, self.clock.now_ms() as f64, kind);
        self.save(&next)?;
        *journal = next;
        Ok(id)
    }
}

#[async_trait]
impl SessionPort for MemorySession {
    fn session_id(&self) -> String {
        self.id.clone()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        self.append(EntryKind::Message { message: message.clone() }, None)
    }
    async fn append_compaction(&self, c: CompactionAppend) -> Result<String, SessionError> {
        self.append(
            EntryKind::Compaction {
                summary: c.summary,
                retained_tail: c.retained_tail,
                tokens_before: c.tokens_before,
                details: c.details,
                usage: c.usage,
            },
            Some(c.id),
        )
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.append(EntryKind::BranchSummary { summary: summary.to_owned(), from_id: from_id.to_owned() }, None)
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.append(EntryKind::Custom { custom_type: custom_type.to_owned(), data }, None)
    }
    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        Ok(SessionContext { messages: build_context_entries(&lock(&self.journal).branch()) })
    }
    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        Ok(lock(&self.journal).branch())
    }
    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        Ok(lock(&self.journal).entries.clone())
    }
    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        Ok(lock(&self.journal).leaf_id.clone())
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        let mut journal = lock(&self.journal);
        if let Some(id) = id
            && !journal.entries.iter().any(|e| e.id == id)
        {
            return Err(SessionError(format!("Entry {id} not found")));
        }
        let mut next = journal.clone();
        next.leaf_id = id.map(str::to_owned);
        self.save(&next)?;
        *journal = next;
        Ok(())
    }
}
