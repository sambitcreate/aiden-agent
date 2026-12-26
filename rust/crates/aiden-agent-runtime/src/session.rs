//! `SessionPort` (`pi-session-port.ts`): the run's model-context journal, a tree of entries
//! with a leaf pointer. D11: the Rust port persists to a Rust-owned `rust-runs/` document and
//! never writes Pi JSONL journals.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource};
use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::Value;
use aiden_pi_ai::{AssistantMessage, StopReason, Usage};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use aiden_agent_core::{AgentMessage, BranchSummaryMessage, CompactionSummaryMessage};

use crate::effects::Effect;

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
        /// Whether a hook made this summary (`fromHook`). Pi then leaves its file lists out of the
        /// next one.
        #[serde(rename = "fromHook", default)]
        from_hook: bool,
    },
    /// `branch_summary`.
    BranchSummary {
        /// The summary.
        summary: String,
        /// The entry the branch left from (Pi journals may record `null`: read as empty).
        #[serde(rename = "fromId", default, deserialize_with = "null_as_empty")]
        from_id: String,
        /// Optional branch summary details (e.g. `{ readFiles, modifiedFiles }`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        details: Option<Value>,
        /// Whether this branch summary was created by an extension hook (`fromHook`).
        #[serde(rename = "fromHook", default)]
        from_hook: bool,
    },
    /// `custom`: host state, never model context.
    Custom {
        /// Namespace.
        #[serde(rename = "customType")]
        custom_type: String,
        /// Data (Pi omits it when undefined).
        #[serde(default)]
        data: Value,
    },
}

fn null_as_empty<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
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

/// `appendBranchSummary` full input (`{ id?, fromId, summary, details?, fromHook? }`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BranchSummaryAppend {
    /// Explicit entry id (e.g. `aiden-fork-summary-<afterMessageId>`); generated when `None`.
    pub id: Option<String>,
    /// The entry the branch left from (`None` serializes as JSON `null`).
    pub from_id: Option<String>,
    /// Summary text.
    pub summary: String,
    /// Optional structured details (e.g. `{ readFiles, modifiedFiles }`).
    pub details: Option<Value>,
    /// Whether an extension hook produced this branch summary (`fromHook`).
    pub from_hook: bool,
}

/// `buildContext()`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionContext {
    /// Model context.
    pub messages: Vec<AgentMessage>,
}

/// One `withEntryProjectors` callback: a custom entry's model messages.
pub type EntryProjector = Arc<dyn Fn(&SessionEntry) -> Vec<AgentMessage> + Send + Sync>;
/// Projectors keyed by `customType`.
pub type EntryProjectors = std::collections::BTreeMap<String, EntryProjector>;
/// A custom entry projector receiving `(entry, visible_index, visible_entries)` where Aiden's
/// `aiden.*` namespace and other custom entry types are filtered out (`PiEntryProjector`).
pub type ContextEntryProjector =
    Arc<dyn Fn(&SessionEntry, usize, &[SessionEntry]) -> Result<Vec<AgentMessage>, String> + Send + Sync>;
/// Context-aware projectors keyed by `customType`.
pub type ContextEntryProjectors = std::collections::BTreeMap<String, ContextEntryProjector>;

/// `withEntryProjectors`: a view over the same durable journal whose custom entries can
/// contribute model messages. Appends still reach the real session; the native session object
/// is never exposed through the view.
pub struct ProjectedSession {
    inner: Arc<dyn SessionPort>,
    projectors: EntryProjectors,
    context_projectors: ContextEntryProjectors,
}

impl ProjectedSession {
    /// A view over `inner` with no projectors.
    pub fn new(inner: Arc<dyn SessionPort>) -> Self {
        Self { inner, projectors: EntryProjectors::new(), context_projectors: ContextEntryProjectors::new() }
    }

    /// The same view with `custom_type` projected through `projector`.
    pub fn with_projector(mut self, custom_type: impl Into<String>, projector: EntryProjector) -> Self {
        self.projectors.insert(custom_type.into(), projector);
        self
    }

    /// The same view with context-aware projectors (extension entry projectors).
    pub fn with_context_projectors(mut self, projectors: ContextEntryProjectors) -> Self {
        self.context_projectors = projectors;
        self
    }

    fn context_from(
        projectors: &EntryProjectors,
        context_projectors: &ContextEntryProjectors,
        branch: &[SessionEntry],
    ) -> Result<SessionContext, SessionError> {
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
                    messages.extend(retained_tail.iter().cloned());
                }
                &branch[index + 1..]
            }
            None => branch,
        };
        for (idx, entry) in entries.iter().enumerate() {
            match &entry.kind {
                EntryKind::Message { message } => messages.push(message.clone()),
                EntryKind::BranchSummary { summary, from_id, .. } if !summary.is_empty() => {
                    messages.push(AgentMessage::BranchSummary(BranchSummaryMessage {
                        summary: summary.clone(),
                        from_id: from_id.clone(),
                        timestamp: entry.timestamp,
                    }));
                }
                EntryKind::Custom { custom_type, .. } => {
                    if let Some(projector) = context_projectors.get(custom_type) {
                        let visible: Vec<SessionEntry> = entries
                            .iter()
                            .filter(|candidate| match &candidate.kind {
                                EntryKind::Custom { custom_type: ct, .. } => ct == custom_type,
                                _ => true,
                            })
                            .cloned()
                            .collect();
                        let visible_index = visible.iter().position(|c| c.id == entry.id).unwrap_or(idx);
                        let projected = projector(&entry.clone(), visible_index, &visible).map_err(SessionError)?;
                        messages.extend(projected);
                    } else if let Some(projector) = projectors.get(custom_type) {
                        messages.extend(projector(entry));
                    }
                }
                _ => {}
            }
        }
        Ok(SessionContext { messages })
    }
}

impl std::fmt::Debug for ProjectedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectedSession").finish_non_exhaustive()
    }
}

#[async_trait]
impl SessionPort for ProjectedSession {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        self.inner.append_message(message).await
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        self.inner.append_compaction(compaction).await
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.inner.append_branch_summary(from_id, summary).await
    }
    async fn append_branch_summary_with(&self, append: BranchSummaryAppend) -> Result<String, SessionError> {
        self.inner.append_branch_summary_with(append).await
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.inner.append_custom_entry(custom_type, data).await
    }
    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        Self::context_from(&self.projectors, &self.context_projectors, &self.inner.branch().await?)
    }
    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.inner.branch().await
    }
    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.inner.entries().await
    }
    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        self.inner.leaf_id().await
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        self.inner.move_to(id).await
    }
    fn branch_blocking(&self) -> Option<Vec<SessionEntry>> {
        self.inner.branch_blocking()
    }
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
    /// `appendBranchSummary({ id?, fromId, summary, details? })`: additive TS-faithful overload
    /// preserving explicit entry ids and details. Defaults to [`Self::append_branch_summary`].
    async fn append_branch_summary_with(&self, append: BranchSummaryAppend) -> Result<String, SessionError> {
        self.append_branch_summary(append.from_id.as_deref().unwrap_or(""), &append.summary).await
    }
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

    /// [`SessionPort::branch`] when this journal can answer without I/O (its branch is already in
    /// memory). A turn plans its frozen chat head (`planChatTurnState`) before its prompt is
    /// assembled, on the caller's thread; `None` (the default) keeps a host's prompt from the live
    /// state, because the head needs the branch that turn reads and a journal that cannot answer
    /// here must not state a head it cannot read back.
    fn branch_blocking(&self) -> Option<Vec<SessionEntry>> {
        None
    }
}

/// `buildSessionContext`: the latest compaction on the branch, then what follows it. The
/// retained tail is copied verbatim (pi-session-port.ts keeps every tail message, including a
/// failed assistant reply the compaction coordinator may leave for a later rollback).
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
                messages.extend(retained_tail.iter().cloned());
            }
            &branch[index + 1..]
        }
        None => branch,
    };
    for entry in entries {
        match &entry.kind {
            EntryKind::Message { message } => messages.push(message.clone()),
            EntryKind::BranchSummary { summary, from_id, .. } if !summary.is_empty() => {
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

/// The entries from the first one to `leaf`. A damaged journal can hold a loop of parents: the walk
/// ends where it would meet an entry again.
pub(crate) fn root_to_leaf(entries: &[SessionEntry], leaf: Option<&str>) -> Vec<SessionEntry> {
    let mut left: HashMap<&str, &SessionEntry> = HashMap::with_capacity(entries.len());
    for entry in entries {
        left.entry(&entry.id).or_insert(entry);
    }
    let mut branch = Vec::new();
    let mut next = leaf;
    while let Some(entry) = next.and_then(|id| left.remove(id)) {
        branch.push(entry.clone());
        next = entry.parent_id.as_deref();
    }
    branch.reverse();
    branch
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    entries: Vec<SessionEntry>,
    leaf_id: Option<String>,
}

impl Journal {
    fn branch(&self) -> Vec<SessionEntry> {
        root_to_leaf(&self.entries, self.leaf_id.as_deref())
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
                from_hook: false,
            },
            Some(c.id),
        )
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.append(
            EntryKind::BranchSummary {
                summary: summary.to_owned(),
                from_id: from_id.to_owned(),
                details: None,
                from_hook: false,
            },
            None,
        )
    }
    async fn append_branch_summary_with(&self, append: BranchSummaryAppend) -> Result<String, SessionError> {
        self.append(
            EntryKind::BranchSummary {
                summary: append.summary,
                from_id: append.from_id.unwrap_or_default(),
                details: append.details,
                from_hook: append.from_hook,
            },
            append.id,
        )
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
    fn branch_blocking(&self) -> Option<Vec<SessionEntry>> {
        Some(lock(&self.journal).branch())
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

/// `AIDEN_EFFECT_RECOVERY_MARKER`: the custom entry that records one effect id as covered by a
/// journaled recovery boundary, so a restart never records the same boundary twice.
pub const EFFECT_RECOVERY_MARKER: &str = "aiden.effect-recovery.v1";

/// `recordPiEffectRecoveryBoundary`'s `describe` hook: what the caller knows the pending calls
/// already did (for example the chats a cut-off `child_chats` start created).
pub type EffectRecoveryDescriber = dyn Fn(&[Effect]) -> Option<String> + Send + Sync;

fn recovery_marker(effect_id: &str) -> Value {
    let mut data = aiden_json::Object::new();
    data.insert("effectId", Value::String(effect_id.into()));
    Value::Object(data)
}

fn recorded_effect_ids(entries: &[SessionEntry]) -> std::collections::BTreeSet<String> {
    entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::Custom { custom_type, data } if custom_type == EFFECT_RECOVERY_MARKER => {
                data.get("effectId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned)
            }
            _ => None,
        })
        .collect()
}

/// `recordPiEffectRecoveryBoundary`: journal one assistant message that carries what the caller
/// knows a cut-off call already did, plus one idempotency marker per covered effect. A second
/// pass over the same effects adds nothing.
pub async fn record_effect_recovery_boundary(
    session: &dyn SessionPort,
    effects: &[Effect],
    describe: Option<&EffectRecoveryDescriber>,
    timestamp: f64,
) -> Result<(), SessionError> {
    if effects.is_empty() {
        return Ok(());
    }
    let recorded = recorded_effect_ids(&session.branch().await?);
    let pending: Vec<&Effect> = effects.iter().filter(|effect| !recorded.contains(&effect.effect_id)).collect();
    if pending.is_empty() {
        return Ok(());
    }
    let mut tool_names: Vec<&str> = Vec::new();
    for effect in &pending {
        if !tool_names.contains(&effect.tool_name.as_str()) {
            tool_names.push(effect.tool_name.as_str());
        }
    }
    tool_names.truncate(20);
    let mut text = String::from(
        "Aiden recovery boundary: one or more prior tool calls may have crossed execution before their results were durably committed.",
    );
    if !tool_names.is_empty() {
        text.push_str(" Tools involved: ");
        text.push_str(&tool_names.join(", "));
        text.push('.');
    }
    text.push_str(
        " Do not repeat these operations automatically. Inspect the current state or ask the user before retrying.",
    );
    let pending_owned: Vec<Effect> = pending.iter().map(|effect| (*effect).clone()).collect();
    let known = describe.and_then(|describe| describe(&pending_owned)).map(|text| text.trim().to_owned());
    if let Some(known) = known.filter(|text| !text.is_empty()) {
        text.push(' ');
        text.push_str(&known);
    }
    let message = AgentMessage::Assistant(AssistantMessage {
        content: vec![aiden_pi_ai::Content::text(text)],
        api: "openai-completions".to_owned(),
        provider: "aiden".to_owned(),
        model: "effect-recovery".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp,
        duration_ms: None,
    });
    let transaction_id = aiden_core::RandomIds.uuid();
    append_transaction(session, &transaction_id, async {
        session.append_message(&message).await?;
        for effect in &pending {
            session.append_custom_entry(EFFECT_RECOVERY_MARKER, recovery_marker(&effect.effect_id)).await?;
        }
        Ok(())
    })
    .await
}

/// `AIDEN_PI_TRANSACTION`: begin/commit markers around a multi-entry journal append, so a
/// crash mid-append leaves an open envelope that [`recover_uncommitted_transaction`] rolls back.
pub const PI_TRANSACTION_MARKER: &str = "aiden.pi-transaction.v1";

fn transaction_marker(transaction_id: &str, phase: &str) -> Value {
    let mut data = aiden_json::Object::new();
    data.insert("transactionId", Value::String(transaction_id.into()));
    data.insert("phase", Value::String(phase.into()));
    Value::Object(data)
}

/// `transactionMarker(data)`: `(transactionId, phase)` of a well-formed marker.
fn parse_transaction_marker(data: &Value) -> Option<(String, &str)> {
    let id = data.get("transactionId").and_then(Value::as_str).filter(|id| !id.is_empty())?;
    let phase = data.get("phase").and_then(Value::as_str).filter(|phase| matches!(*phase, "begin" | "commit"))?;
    Some((id.to_owned(), phase))
}

/// `appendPiTransaction(session, operation)`: `begin`, the appends, `commit`. A failed append
/// moves the leaf back to where the transaction started; a failed rollback reports both errors.
pub async fn append_transaction<T>(
    session: &dyn SessionPort,
    transaction_id: &str,
    operation: impl std::future::Future<Output = Result<T, SessionError>>,
) -> Result<T, SessionError> {
    let original_leaf = session.leaf_id().await?;
    let body = async {
        session.append_custom_entry(PI_TRANSACTION_MARKER, transaction_marker(transaction_id, "begin")).await?;
        let result = operation.await?;
        session.append_custom_entry(PI_TRANSACTION_MARKER, transaction_marker(transaction_id, "commit")).await?;
        Ok(result)
    };
    match body.await {
        Ok(result) => Ok(result),
        Err(error) => match session.move_to(original_leaf.as_deref()).await {
            Ok(()) => Err(error),
            Err(rollback) => Err(SessionError(format!(
                "The Pi journal write failed and its partial branch could not be rolled back: {}; rollback: {}",
                error.0, rollback.0
            ))),
        },
    }
}

/// `recoverUncommittedTransaction(session)`: when the branch holds a `begin` without its
/// `commit` (a crash mid-append), move the leaf to the parent of the earliest open envelope so
/// the partial suffix leaves the model context. Run it when a journal is opened.
pub async fn recover_uncommitted_transaction(session: &dyn SessionPort) -> Result<(), SessionError> {
    let branch = session.branch().await?;
    let markers = || {
        branch.iter().filter_map(|entry| match &entry.kind {
            EntryKind::Custom { custom_type, data } if custom_type == PI_TRANSACTION_MARKER => {
                parse_transaction_marker(data).map(|marker| (entry, marker))
            }
            _ => None,
        })
    };
    let mut open: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (_, (id, phase)) in markers() {
        if phase == "begin" {
            open.insert(id);
        } else {
            open.remove(&id);
        }
    }
    if open.is_empty() {
        return Ok(());
    }
    let earliest = markers().find(|(_, (id, phase))| *phase == "begin" && open.contains(id));
    if let Some((entry, _)) = earliest {
        session.move_to(entry.parent_id.as_deref()).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use aiden_core::{FakeClock, SequentialIds};

    use super::*;
    use crate::effects::{EffectState, Lane, Replay};

    fn session() -> MemorySession {
        MemorySession::new("chat", Arc::new(FakeClock::new(1)), Arc::new(SequentialIds::new(7, 0)))
    }

    fn pending(effect_id: &str) -> Effect {
        Effect {
            version: 1,
            effect_id: effect_id.to_owned(),
            operation_id: "operation".to_owned(),
            run_id: "run".to_owned(),
            session_id: "session".to_owned(),
            chat_id: "chat".to_owned(),
            lane: Lane::Foreground,
            turn_id: "turn".to_owned(),
            tool_call_id: format!("call-{effect_id}"),
            tool_name: "write_file".to_owned(),
            replay: Replay::Never,
            state: EffectState::Unknown,
            argument_digest: "0".repeat(64),
            arguments: None,
            prepared_at: 1.0,
            updated_at: 1.0,
            terminal_digest: Some("0".repeat(64)),
            recovery_recorded_at: None,
        }
    }

    fn roles(context: &SessionContext) -> Vec<&'static str> {
        context.messages.iter().map(AgentMessage::role).collect()
    }

    fn phases(entries: &[SessionEntry]) -> Vec<String> {
        entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::Custom { custom_type, data } if custom_type == PI_TRANSACTION_MARKER => {
                    data.get("phase").and_then(Value::as_str).map(str::to_owned)
                }
                _ => None,
            })
            .collect()
    }

    /// Fails effect-recovery marker appends while `fail` is set.
    struct FailingMarkers {
        inner: MemorySession,
        fail: AtomicBool,
    }

    #[async_trait]
    impl SessionPort for FailingMarkers {
        fn session_id(&self) -> String {
            self.inner.session_id()
        }
        async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
            self.inner.append_message(message).await
        }
        async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
            self.inner.append_compaction(compaction).await
        }
        async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
            self.inner.append_branch_summary(from_id, summary).await
        }
        async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
            if custom_type == EFFECT_RECOVERY_MARKER && self.fail.load(Ordering::SeqCst) {
                return Err(SessionError("marker write failed".to_owned()));
            }
            self.inner.append_custom_entry(custom_type, data).await
        }
        async fn build_context(&self) -> Result<SessionContext, SessionError> {
            self.inner.build_context().await
        }
        async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
            self.inner.branch().await
        }
        async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
            self.inner.entries().await
        }
        async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
            self.inner.leaf_id().await
        }
        async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
            self.inner.move_to(id).await
        }
    }

    #[tokio::test]
    async fn the_recovery_boundary_commits_inside_one_transaction() {
        let journal = session();
        journal.append_message(&AgentMessage::user_text("request", 1.0)).await.unwrap();
        record_effect_recovery_boundary(&journal, &[pending("a"), pending("b")], None, 2.0).await.unwrap();
        let branch = journal.branch().await.unwrap();
        assert_eq!(phases(&branch), ["begin", "commit"]);
        assert_eq!(recorded_effect_ids(&branch).into_iter().collect::<Vec<_>>(), ["a", "b"]);
        // A committed envelope is never rolled back on reopen.
        recover_uncommitted_transaction(&journal).await.unwrap();
        assert_eq!(roles(&journal.build_context().await.unwrap()), ["user", "assistant"]);
    }

    #[tokio::test]
    async fn a_failed_boundary_append_rolls_back_and_a_retry_records_it_once() {
        let journal = FailingMarkers { inner: session(), fail: AtomicBool::new(true) };
        journal.append_message(&AgentMessage::user_text("request", 1.0)).await.unwrap();
        let error = record_effect_recovery_boundary(&journal, &[pending("a")], None, 2.0).await.unwrap_err();
        assert_eq!(error.0, "marker write failed");
        assert_eq!(roles(&journal.build_context().await.unwrap()), ["user"]);
        assert!(recorded_effect_ids(&journal.branch().await.unwrap()).is_empty());

        journal.fail.store(false, Ordering::SeqCst);
        record_effect_recovery_boundary(&journal, &[pending("a")], None, 3.0).await.unwrap();
        record_effect_recovery_boundary(&journal, &[pending("a")], None, 4.0).await.unwrap();
        assert_eq!(roles(&journal.build_context().await.unwrap()), ["user", "assistant"]);
    }

    #[tokio::test]
    async fn reopening_after_a_crash_mid_boundary_drops_the_partial_suffix() {
        let journal = session();
        journal.append_message(&AgentMessage::user_text("request", 1.0)).await.unwrap();
        // A crash after `begin` and the boundary message, before any marker or `commit`.
        journal.append_custom_entry(PI_TRANSACTION_MARKER, transaction_marker("crashed", "begin")).await.unwrap();
        journal.append_message(&AgentMessage::user_text("partial", 2.0)).await.unwrap();
        recover_uncommitted_transaction(&journal).await.unwrap();
        assert_eq!(roles(&journal.build_context().await.unwrap()), ["user"]);
        // Without markers on the branch, the next restart records the boundary exactly once.
        record_effect_recovery_boundary(&journal, &[pending("a")], None, 3.0).await.unwrap();
        record_effect_recovery_boundary(&journal, &[pending("a")], None, 4.0).await.unwrap();
        assert_eq!(roles(&journal.build_context().await.unwrap()), ["user", "assistant"]);
    }
}
