//! One Pi Durable commit: ids and the sequence number it takes, and the records it writes.
//!
//! A commit changes only the records it is about. A document is always written as a full value,
//! which Pi reads like any other revision.

use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};
use serde_json::{Map, Value, json};

use super::{AGENT_DOC, INBOX_DOC, LIVE_DOC, PROVIDER_DOC, ROOT, USAGE_DOC, docs, parse_object, unreadable};
use crate::durable_harness::{DurableError, DurableModelRef, map_sqlite_err, now_ms};

/// Where a document lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Conversation(i64),
    Task(i64),
}

impl Scope {
    pub(super) fn columns(self) -> (&'static str, i64) {
        match self {
            Self::Conversation(id) => ("conversation", id),
            Self::Task(id) => ("task", id),
        }
    }
}

/// Which entry a new entry makes the start of the active context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Head {
    None,
    Itself,
    Entry(i64),
}

pub(crate) struct EntryDraft<'a> {
    pub(crate) kind: &'a str,
    pub(crate) head: Head,
    pub(crate) data: Option<Value>,
    pub(crate) model: Vec<Value>,
    pub(crate) by_task: Option<i64>,
}

impl<'a> EntryDraft<'a> {
    pub(crate) fn new(kind: &'a str, data: Option<Value>, model: Vec<Value>) -> Self {
        Self { kind, head: Head::None, data, model, by_task: None }
    }
}

pub(crate) struct Commit<'c> {
    tx: Transaction<'c>,
    seq: i64,
    next_id: i64,
    now: i64,
}

impl<'c> Commit<'c> {
    pub(crate) fn begin(conn: &'c Connection) -> Result<Self, DurableError> {
        // Immediate: the counters read here must still be the file's when the commit lands.
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(map_sqlite_err)?;
        let (next_id, seq): (String, i64) = tx
            .query_row("SELECT next_id, next_seq FROM durable_metadata", [], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(map_sqlite_err)?;
        let next_id = next_id.parse().map_err(|_| unreadable("its next id is not a number"))?;
        Ok(Self { tx, seq, next_id, now: now_ms() })
    }

    pub(crate) fn finish(self) -> Result<(), DurableError> {
        self.tx
            .execute(
                "UPDATE durable_metadata SET next_id = ?1, next_seq = ?2",
                params![self.next_id.to_string(), self.seq + 1],
            )
            .map_err(map_sqlite_err)?;
        self.tx.commit().map_err(map_sqlite_err)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.tx
    }

    pub(super) fn now(&self) -> i64 {
        self.now
    }

    fn mint(&mut self, record_type: &str) -> Result<i64, DurableError> {
        let id = self.next_id;
        self.next_id += 1;
        self.claim(id, record_type)?;
        Ok(id)
    }

    /// Take a known id. The next one minted comes after it.
    pub(super) fn claim(&mut self, id: i64, record_type: &str) -> Result<(), DurableError> {
        self.next_id = self.next_id.max(id + 1);
        self.tx
            .execute("INSERT INTO record_ids (id, record_type) VALUES (?1, ?2)", params![id, record_type])
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    // --- conversations ---

    /// Create a conversation with the documents Pi gives every new one. Returns its id.
    pub(crate) fn create_conversation(&mut self, id: Option<i64>) -> Result<i64, DurableError> {
        let id = match id {
            Some(id) => {
                self.claim(id, "conversation")?;
                id
            }
            None => self.mint("conversation")?,
        };
        self.tx
            .execute(
                "INSERT INTO conversations (id, owner_conversation_id, owner_task_id, record) VALUES (?1, NULL, NULL, ?2)",
                params![id, json!({ "id": id }).to_string()],
            )
            .map_err(map_sqlite_err)?;
        let scope = Scope::Conversation(id);
        self.put_doc(LIVE_DOC, scope, None, &json!({}))?;
        self.put_doc(INBOX_DOC, scope, None, &json!({ "items": [] }))?;
        self.put_doc(USAGE_DOC, scope, None, &json!({ "models": {}, "tools": {} }))?;
        self.put_doc(PROVIDER_DOC, scope, None, &json!({ "sessionId": uuid_v7(self.now) }))?;
        self.put_doc(AGENT_DOC, scope, None, &json!({}))?;
        Ok(id)
    }

    /// Save the model a conversation answers with, leaving every other setting as it is.
    pub(crate) fn set_agent_model(&mut self, conversation: i64, model: &DurableModelRef) -> Result<(), DurableError> {
        let scope = Scope::Conversation(conversation);
        let mut agent = self.object(AGENT_DOC, scope)?;
        let model = json!({ "provider": model.provider, "modelId": model.model_id });
        if agent.get("model") != Some(&model) {
            agent.insert("model".to_owned(), model);
            self.put_doc(AGENT_DOC, scope, None, &Value::Object(agent))?;
        }
        Ok(())
    }

    // --- entries ---

    pub(crate) fn append_entry(&mut self, conversation: i64, draft: EntryDraft<'_>) -> Result<i64, DurableError> {
        let id = self.mint("entry")?;
        self.insert_entry(conversation, id, draft)?;
        Ok(id)
    }

    /// Write an entry whose id is already claimed.
    pub(super) fn insert_entry(&self, conversation: i64, id: i64, draft: EntryDraft<'_>) -> Result<(), DurableError> {
        let head = match draft.head {
            Head::None => None,
            Head::Itself => Some(id),
            Head::Entry(head) => Some(head),
        };
        let mut record = Map::new();
        if !draft.model.is_empty() {
            let model = draft.model.into_iter().map(super::runs::whole_message).collect();
            record.insert("model".to_owned(), Value::Array(model));
        }
        record.insert("kind".to_owned(), json!(draft.kind));
        record.insert("id".to_owned(), json!(id));
        record.insert("conversationId".to_owned(), json!(conversation));
        for (key, value) in [("head", head), ("byTaskId", draft.by_task)] {
            if let Some(value) = value {
                record.insert(key.to_owned(), json!(value));
            }
        }
        if let Some(data) = draft.data {
            record.insert("data".to_owned(), data);
        }
        self.tx
            .execute(
                "INSERT INTO entries (id, conversation_id, head, commit_seq, record) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, conversation, head, self.seq, Value::Object(record).to_string()],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    pub(super) fn latest_entry(&self, conversation: i64) -> Result<Option<i64>, DurableError> {
        self.tx
            .query_row(
                "SELECT id FROM entries WHERE conversation_id = ?1 ORDER BY id DESC LIMIT 1",
                params![conversation],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)
    }

    // --- submissions ---

    pub(super) fn submission(&self, id: i64) -> Result<Option<Map<String, Value>>, DurableError> {
        let raw: Option<String> = self
            .tx
            .query_row("SELECT record FROM submissions WHERE id = ?1", params![id], |row| row.get(0))
            .optional()
            .map_err(map_sqlite_err)?;
        raw.map(|raw| parse_object(&raw, "a message")).transpose()
    }

    /// Add a submission. `record` has everything but its id and conversation.
    pub(super) fn insert_submission(
        &mut self,
        conversation: i64,
        id: Option<i64>,
        mut record: Map<String, Value>,
    ) -> Result<i64, DurableError> {
        let id = match id {
            Some(id) => {
                self.claim(id, "submission")?;
                id
            }
            None => self.mint("submission")?,
        };
        record.insert("conversationId".to_owned(), json!(conversation));
        record.insert("id".to_owned(), json!(id));
        self.tx
            .execute(
                "INSERT INTO submissions (id, conversation_id, request_id, status, record) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    conversation,
                    super::text(&record, "requestId"),
                    super::text(&record, "status"),
                    Value::Object(record.clone()).to_string()
                ],
            )
            .map_err(map_sqlite_err)?;
        Ok(id)
    }

    /// Append a note and remember it by `request_id`, so it is never written twice.
    pub(crate) fn write_once(
        &mut self,
        conversation: i64,
        request_id: &str,
        draft: EntryDraft<'_>,
    ) -> Result<(), DurableError> {
        let entry = self.append_entry(conversation, draft)?;
        let mut record = Map::new();
        record.insert("requestId".to_owned(), json!(request_id));
        record.insert("type".to_owned(), json!("write"));
        record.insert("status".to_owned(), json!("done"));
        record.insert("entry".to_owned(), json!(entry));
        self.insert_submission(conversation, None, record).map(drop)
    }

    pub(super) fn update_submission(&self, id: i64, record: &Map<String, Value>) -> Result<(), DurableError> {
        self.tx
            .execute(
                "UPDATE submissions SET status = ?1, record = ?2 WHERE id = ?3",
                params![super::text(record, "status"), Value::Object(record.clone()).to_string(), id],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    // --- tasks ---

    pub(super) fn task(&self, id: i64) -> Result<Option<Map<String, Value>>, DurableError> {
        docs::task(&self.tx, id)
    }

    pub(super) fn create_task(
        &mut self,
        conversation: i64,
        kind: &str,
        version: i64,
        input: Value,
        owner: Option<i64>,
        checkpoint: Value,
    ) -> Result<i64, DurableError> {
        let id = self.mint("task")?;
        let mut record = Map::new();
        record.insert("id".to_owned(), json!(id));
        record.insert("conversationId".to_owned(), json!(conversation));
        record.insert("kind".to_owned(), json!(kind));
        record.insert("version".to_owned(), json!(version));
        record.insert("input".to_owned(), input);
        if let Some(owner) = owner {
            record.insert("owner".to_owned(), json!(owner));
        }
        record.insert("background".to_owned(), json!(false));
        record.insert("abortRequested".to_owned(), json!(false));
        record.insert("state".to_owned(), json!({ "status": "pending", "checkpoint": checkpoint }));
        self.put_task(&record)?;
        Ok(id)
    }

    pub(super) fn put_task(&self, record: &Map<String, Value>) -> Result<(), DurableError> {
        let flag = |key: &str| i64::from(record.get(key) == Some(&Value::Bool(true)));
        self.tx
            .execute(
                "INSERT INTO tasks (id, conversation_id, kind, status, abort_requested, background, record)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (id) DO UPDATE SET status = excluded.status, abort_requested = excluded.abort_requested,
                     background = excluded.background, record = excluded.record",
                params![
                    super::id_of(record, "id"),
                    super::id_of(record, "conversationId"),
                    super::text(record, "kind"),
                    docs::task_status(record),
                    flag("abortRequested"),
                    flag("background"),
                    Value::Object(record.clone()).to_string()
                ],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Move a task to `state`. A terminal task forgets its memos and retires its documents, as in Pi.
    pub(super) fn set_task_state(&mut self, mut record: Map<String, Value>, state: Value) -> Result<(), DurableError> {
        let status = state.get("status").and_then(Value::as_str).unwrap_or_default().to_owned();
        record.insert("state".to_owned(), state);
        record.shift_remove("restarts");
        if status == "running" && !record.contains_key("startedAt") {
            record.insert("startedAt".to_owned(), json!(self.now));
        }
        if status == "terminal" {
            record.shift_remove("memos");
            if !record.contains_key("endedAt") {
                record.insert("endedAt".to_owned(), json!(self.now));
            }
            self.retire_task_docs(super::id_of(&record, "id").unwrap_or_default())?;
        }
        self.put_task(&record)
    }

    // --- documents ---

    pub(super) fn doc(&self, kind: &str, scope: Scope, key: Option<&str>) -> Result<Option<Value>, DurableError> {
        docs::read(&self.tx, kind, scope, key)
    }

    /// The current value of a document Aiden and Pi keep as an object, empty when it was never written.
    pub(super) fn object(&self, kind: &str, scope: Scope) -> Result<Map<String, Value>, DurableError> {
        match self.doc(kind, scope, None)? {
            Some(Value::Object(object)) => Ok(object),
            None => Ok(Map::new()),
            Some(_) => Err(unreadable(kind)),
        }
    }

    pub(super) fn live(&self, conversation: i64) -> Result<Map<String, Value>, DurableError> {
        docs::live(&self.tx, conversation)
    }

    pub(super) fn put_live(&mut self, conversation: i64, live: Map<String, Value>) -> Result<(), DurableError> {
        self.put_doc(LIVE_DOC, Scope::Conversation(conversation), None, &Value::Object(live))
    }

    /// Write a document's whole value, creating it on first use.
    pub(super) fn put_doc(
        &mut self,
        kind: &str,
        scope: Scope,
        key: Option<&str>,
        value: &Value,
    ) -> Result<(), DurableError> {
        let (id, current_only) = match docs::find(&self.tx, kind, scope, key)? {
            Some((id, record)) => {
                let rewindable =
                    matches!(scope, Scope::Conversation(_)) && super::text(&record, "history") != Some("latest");
                (id, !rewindable)
            }
            None => self.create_doc(kind, scope, key)?,
        };
        let version = docs::written_version(&self.tx, kind, id)?;
        if current_only {
            self.tx
                .execute("DELETE FROM document_revisions WHERE document_id = ?1", params![id])
                .map_err(map_sqlite_err)?;
        }
        self.tx
            .execute(
                "INSERT OR REPLACE INTO document_revisions (document_id, seq, kind, version, content)
                 VALUES (?1, ?2, 'base', ?3, ?4)",
                params![id, self.seq, version, value.to_string()],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    fn create_doc(&mut self, kind: &str, scope: Scope, key: Option<&str>) -> Result<(i64, bool), DurableError> {
        let id = self.mint("document")?;
        let (scope_kind, owner) = scope.columns();
        let mut record = Map::new();
        record.insert("id".to_owned(), json!(id));
        record.insert("kind".to_owned(), json!(kind));
        if let Some(key) = key {
            record.insert("key".to_owned(), json!(key));
        }
        let rewindable = kind == AGENT_DOC;
        match scope {
            Scope::Conversation(id) => {
                record.insert("scope".to_owned(), json!({ "kind": scope_kind, "conversationId": id }));
                record.insert("history".to_owned(), json!(if rewindable { "rewindable" } else { "latest" }));
                record.insert("fork".to_owned(), json!(if rewindable { "asOf" } else { "initial" }));
            }
            Scope::Task(id) => {
                record.insert("scope".to_owned(), json!({ "kind": scope_kind, "taskId": id }));
            }
        }
        record.insert("createdAt".to_owned(), json!(self.seq));
        self.tx
            .execute(
                "INSERT INTO documents (id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
                params![
                    id,
                    kind,
                    i64::from(key.is_some()),
                    key.unwrap_or_default(),
                    scope_kind,
                    owner,
                    self.seq,
                    Value::Object(record).to_string()
                ],
            )
            .map_err(map_sqlite_err)?;
        Ok((id, !rewindable))
    }

    /// End a document. Its address can be used again.
    fn retire(&self, id: i64, mut record: Map<String, Value>) -> Result<(), DurableError> {
        record.insert("retiredAt".to_owned(), json!(self.seq));
        self.tx
            .execute(
                "UPDATE documents SET retired_at = ?1, record = ?2 WHERE id = ?3",
                params![self.seq, Value::Object(record).to_string(), id],
            )
            .map_err(map_sqlite_err)?;
        self.tx
            .execute("DELETE FROM document_revisions WHERE document_id = ?1", params![id])
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    pub(super) fn retire_doc(&self, kind: &str, scope: Scope, key: Option<&str>) -> Result<(), DurableError> {
        match docs::find(&self.tx, kind, scope, key)? {
            Some((id, record)) => self.retire(id, record),
            None => Ok(()),
        }
    }

    fn retire_task_docs(&self, task: i64) -> Result<(), DurableError> {
        for (id, record) in docs::live_docs(&self.tx, Scope::Task(task))? {
            self.retire(id, record)?;
        }
        Ok(())
    }

    /// Add a message's usage to the conversation's totals.
    pub(super) fn record_usage(
        &mut self,
        conversation: i64,
        bucket: &str,
        key: &str,
        usage: &Value,
    ) -> Result<(), DurableError> {
        let scope = Scope::Conversation(conversation);
        let mut totals = self.object(USAGE_DOC, scope)?;
        let kept = totals.entry(bucket).or_insert_with(|| json!({})).as_object_mut();
        let kept = kept.ok_or_else(|| unreadable(USAGE_DOC))?;
        match kept.get_mut(key) {
            Some(total) => add_numbers(total, usage),
            None => {
                kept.insert(key.to_owned(), usage.clone());
            }
        }
        self.put_doc(USAGE_DOC, scope, None, &Value::Object(totals))
    }
}

/// Add every counter of `usage` to `total`; one only `usage` reports starts there.
fn add_numbers(total: &mut Value, usage: &Value) {
    if let (Value::Object(total), Value::Object(usage)) = (&mut *total, usage) {
        for (key, more) in usage {
            match total.get_mut(key) {
                Some(kept) => add_numbers(kept, more),
                None => {
                    total.insert(key.clone(), more.clone());
                }
            }
        }
    } else if let (Some(a), Some(b)) = (total.as_i64(), usage.as_i64()) {
        *total = json!(a.saturating_add(b));
    } else if let (Some(a), Some(b)) = (total.as_f64(), usage.as_f64()) {
        *total = json!(a + b);
    }
}

/// The id a provider sees for this conversation: Pi mints a version 7 UUID.
fn uuid_v7(now: i64) -> String {
    let mut bytes = uuid::Uuid::new_v4().into_bytes();
    bytes[..6].copy_from_slice(&now.to_be_bytes()[2..]);
    bytes[6] = 0x70 | (bytes[6] & 0x0f);
    uuid::Uuid::from_bytes(bytes).to_string()
}

/// Create the conversation a Bot talks in unless it exists.
pub(super) fn ensure_root(conn: &Connection) -> Result<(), DurableError> {
    let exists: bool = conn
        .query_row("SELECT EXISTS (SELECT 1 FROM conversations WHERE id = ?1)", params![ROOT], |row| row.get(0))
        .map_err(map_sqlite_err)?;
    if exists {
        return Ok(());
    }
    let mut commit = Commit::begin(conn)?;
    commit.create_conversation(Some(ROOT))?;
    commit.finish()
}

/// The model a conversation answers with.
pub(crate) fn agent_model(conn: &Connection, conversation: i64) -> Result<Option<DurableModelRef>, DurableError> {
    let agent = docs::read(conn, AGENT_DOC, Scope::Conversation(conversation), None)?;
    let model = agent.and_then(|mut agent| agent.get_mut("model").map(Value::take));
    Ok(model.and_then(|model| serde_json::from_value(model).ok()))
}
