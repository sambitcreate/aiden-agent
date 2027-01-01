//! [`SqliteDurableStorage`]: a Bot's saved conversation, kept in Pi Durable's own format
//! ([`crate::pi_session`]) so the Electron app and this one can use the same file.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};

use super::{
    DurableAgentConfig, DurableError, DurableModelRef, DurableTaskRecord, EntryPage, EntryRecord, EntryScanOrder,
    RESET_ENTRY_KIND, ShownOutput, SubmissionRecord, SubmitInput, ToolReplay, WATCH_WINDOW_SIZE, identity, lock,
    map_sqlite_err, user_message,
};
use crate::pi_session::{
    self, CallPlace, Commit, EntryDraft, Head, Names, Outcome, ResumePoint, ToolCallState, ToolOutcome,
};

/// SQLite-backed storage for [`super::DurableHarness`] (supports both on-disk files and `:memory:`).
pub struct SqliteDurableStorage {
    pub(crate) conn: Mutex<Connection>,
    names: Names,
    on_storage_error: Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>,
}

fn sql_id(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(-1)
}

fn sql_ids(ids: &[u64]) -> Vec<i64> {
    ids.iter().copied().map(sql_id).collect()
}

impl SqliteDurableStorage {
    /// Register a callback invoked whenever a SQLite storage error occurs on this database.
    pub fn set_on_storage_error(&self, cb: Arc<dyn Fn(&str) + Send + Sync>) {
        *lock(&self.on_storage_error) = Some(cb);
    }

    fn report_err(&self, error: DurableError) -> DurableError {
        if let Some(cb) = lock(&self.on_storage_error).clone() {
            cb(&error.to_string());
        }
        error
    }

    /// Open or create an on-disk session database. One the Electron app wrote is used as it is; one a
    /// newer app wrote is refused untouched ([`DurableError::ForeignSession`]).
    pub fn open_file(path: &Path) -> Result<Arc<Self>, DurableError> {
        pi_session::open_session(path).map(Self::over)
    }

    /// [`Self::open_file`] with an explicit `PRAGMA max_page_count` ceiling.
    pub fn open_file_with_max_pages(path: &Path, max_page_count: u32) -> Result<Arc<Self>, DurableError> {
        pi_session::open_session_with_max_pages(path, max_page_count).map(Self::over)
    }

    /// Open an in-memory SQLite storage (`MemoryStorage`).
    pub fn open_memory() -> Result<Arc<Self>, DurableError> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        pi_session::prepare(&conn)?;
        Ok(Self::over(conn))
    }

    fn over(conn: Connection) -> Arc<Self> {
        Arc::new(Self { conn: Mutex::new(conn), names: Names::default(), on_storage_error: Mutex::new(None) })
    }

    fn known(&self, conversation: &str) -> Result<i64, DurableError> {
        self.names
            .id(conversation)
            .ok_or_else(|| DurableError::Other(format!("Conversation {conversation} does not exist")))
    }

    fn write<T>(&self, change: impl FnOnce(&mut Commit<'_>) -> Result<T, DurableError>) -> Result<T, DurableError> {
        let conn = lock(&self.conn);
        let mut commit = Commit::begin(&conn)?;
        let out = change(&mut commit)?;
        commit.finish()?;
        Ok(out)
    }

    /// Ensure a conversation exists and answers with `agent`'s model, when it names one.
    pub fn ensure_conversation(&self, id: &str, agent: &DurableAgentConfig) -> Result<(), DurableError> {
        let known = match self.names.id(id) {
            Some(known) => known,
            None => {
                let created = self.write(|commit| commit.create_conversation(None))?;
                self.names.add(id, created);
                created
            }
        };
        self.set_model(known, agent.model.as_ref())
    }

    /// Save the model a conversation answers with, so the Electron app goes on with the same one.
    pub(super) fn set_agent_model(&self, id: &str, model: Option<&DurableModelRef>) -> Result<(), DurableError> {
        self.set_model(self.known(id)?, model)
    }

    fn set_model(&self, conversation: i64, model: Option<&DurableModelRef>) -> Result<(), DurableError> {
        let Some(model) = model else { return Ok(()) };
        if pi_session::agent_model(&lock(&self.conn), conversation)?.as_ref() == Some(model) {
            return Ok(());
        }
        self.write(|commit| commit.set_agent_model(conversation, model))
    }

    fn append(&self, conversation: &str, batch: Vec<EntryDraft<'_>>) -> Result<Vec<EntryRecord>, DurableError> {
        let known = self.known(conversation)?;
        let ids = self.write(|commit| {
            batch.into_iter().map(|draft| commit.append_entry(known, draft)).collect::<Result<Vec<_>, _>>()
        })?;
        let conn = lock(&self.conn);
        ids.into_iter().map(|id| self.entry(&conn, known, id)).collect()
    }

    fn entry(&self, conn: &Connection, conversation: i64, id: i64) -> Result<EntryRecord, DurableError> {
        self.page(conn, conversation, "id = ?", &[id], false, Some(1))?
            .pop()
            .ok_or_else(|| DurableError::Storage("A saved entry could not be read back.".to_owned()))
    }

    fn page(
        &self,
        conn: &Connection,
        conversation: i64,
        condition: &str,
        bounds: &[i64],
        newest_first: bool,
        limit: Option<usize>,
    ) -> Result<Vec<EntryRecord>, DurableError> {
        pi_session::entry_page(conn, &self.names, conversation, condition, bounds, newest_first, limit)
    }

    /// Append one entry to `conversation_id`.
    pub fn append_entry(
        &self,
        conversation_id: &str,
        kind: &str,
        head: Option<u64>,
        data: Option<Value>,
        model: Vec<Value>,
    ) -> Result<EntryRecord, DurableError> {
        let mut draft = EntryDraft::new(kind, data, model);
        draft.head = head.map_or(Head::None, |head| Head::Entry(sql_id(head)));
        self.append_draft(conversation_id, draft)
    }

    /// Append a head marker that starts the active context at itself.
    pub fn append_self_head(
        &self,
        conversation_id: &str,
        kind: &str,
        data: Option<Value>,
        model: Vec<Value>,
    ) -> Result<EntryRecord, DurableError> {
        let mut draft = EntryDraft::new(kind, data, model);
        draft.head = Head::Itself;
        self.append_draft(conversation_id, draft)
    }

    fn append_draft(&self, conversation: &str, draft: EntryDraft<'_>) -> Result<EntryRecord, DurableError> {
        self.append(conversation, vec![draft])?
            .pop()
            .ok_or_else(|| DurableError::Storage("A saved entry could not be read back.".to_owned()))
    }

    /// Append several entries in one transaction.
    pub fn append_entries(
        &self,
        conversation_id: &str,
        batch: Vec<(String, Option<Value>, Vec<Value>)>,
    ) -> Result<Vec<EntryRecord>, DurableError> {
        let kinds: Vec<String> = batch.iter().map(|(kind, ..)| kind.clone()).collect();
        let drafts = kinds.iter().zip(batch).map(|(kind, (_, data, model))| EntryDraft::new(kind, data, model));
        self.append(conversation_id, drafts.collect())
    }

    /// Append an entry unless one of this kind already carries the same `data.effectId`. The check and
    /// the append share one transaction, so a failed append leaves nothing behind and a restart finds it.
    pub fn append_entry_for_effect(
        &self,
        conversation_id: &str,
        effect_id: &str,
        kind: &str,
        data: Option<Value>,
    ) -> Result<bool, DurableError> {
        let known = self.known(conversation_id)?;
        let conn = lock(&self.conn);
        let mut commit = Commit::begin(&conn)?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM entries WHERE conversation_id = ?1
                 AND json_extract(record, '$.kind') = ?2 AND json_extract(record, '$.data.effectId') = ?3)",
                params![known, kind, effect_id],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if exists {
            return Ok(false);
        }
        commit.append_entry(known, EntryDraft::new(kind, data, Vec::new()))?;
        commit.finish()?;
        Ok(true)
    }

    /// Append a reset head marker whose `head` points to itself (hiding all prior entries).
    pub fn append_reset(&self, conversation_id: &str, summary: &str) -> Result<EntryRecord, DurableError> {
        let model = vec![user_message(&Value::String(summary.to_owned()))];
        self.append_self_head(conversation_id, RESET_ENTRY_KIND, Some(json!({ "summary": summary })), model)
    }

    /// One entry by id, including history the active context no longer shows.
    pub fn entry_by_id(&self, conversation_id: &str, id: u64) -> Result<Option<EntryRecord>, DurableError> {
        let known = self.known(conversation_id)?;
        Ok(self.page(&lock(&self.conn), known, "id = ?", &[sql_id(id)], false, Some(1))?.pop())
    }

    /// Every committed entry of a conversation (newest first), compacted ones included.
    pub fn all_entries(&self, conversation_id: &str) -> Result<Vec<EntryRecord>, DurableError> {
        let mut entries = Vec::new();
        let mut cursor = None;
        loop {
            let page = self.scan_entries(conversation_id, EntryScanOrder::Descending, 5_000, cursor)?;
            entries.extend(page.items);
            cursor = page.next;
            if cursor.is_none() {
                return Ok(entries);
            }
        }
    }

    /// Paginated entry scan.
    pub fn scan_entries(
        &self,
        conversation_id: &str,
        order: EntryScanOrder,
        limit: usize,
        cursor: Option<u64>,
    ) -> Result<EntryPage, DurableError> {
        let known = self.known(conversation_id)?;
        let newest_first = order == EntryScanOrder::Descending;
        let (condition, bound) = match (newest_first, cursor) {
            (_, None) => ("id > ?", 0),
            (false, Some(cursor)) => ("id > ?", sql_id(cursor)),
            (true, Some(cursor)) => ("id < ?", sql_id(cursor)),
        };
        let fetch = limit.saturating_add(1);
        let mut items = self.page(&lock(&self.conn), known, condition, &[bound], newest_first, Some(fetch))?;
        let has_more = items.len() > limit;
        items.truncate(limit);
        let next = if has_more { items.last().map(|entry| entry.id) } else { None };
        Ok(EntryPage { items, next })
    }

    /// Active context up to optional entry id `at`: latest head marker (with `id <= at`) followed
    /// by all entries with `id >= marker.head` and `id <= at`.
    pub fn active_context(&self, conversation_id: &str, at: Option<u64>) -> Result<Vec<EntryRecord>, DurableError> {
        let known = self.known(conversation_id)?;
        let conn = lock(&self.conn);
        let cap = at.map_or(i64::MAX, sql_id);
        let marker = self.page(&conn, known, "id <= ? AND head IS NOT NULL", &[cap], true, Some(1))?.pop();
        let Some(marker) = marker else {
            return self.page(&conn, known, "id <= ?", &[cap], false, None);
        };
        let start = marker.head.map_or(0, sql_id);
        let mut entries = vec![marker];
        entries.extend(self.page(&conn, known, "head IS NULL AND id >= ? AND id <= ?", &[start, cap], false, None)?);
        Ok(entries)
    }

    /// Windowed view (newest [`WATCH_WINDOW_SIZE`] entries + `before` cursor).
    pub fn windowed_entries(&self, conversation_id: &str) -> Result<(Vec<EntryRecord>, Option<u64>), DurableError> {
        let known = self.known(conversation_id)?;
        let mut newest = self.page(&lock(&self.conn), known, "id > ?", &[0], true, Some(WATCH_WINDOW_SIZE + 1))?;
        let before = if newest.len() > WATCH_WINDOW_SIZE { newest.pop().map(|entry| entry.id) } else { None };
        newest.reverse();
        Ok((newest, before))
    }

    /// Create or deduplicate a submission. Returns `(record, deduped)`. A `queued` one waits behind the
    /// running turn; any other starts a turn of its own and has its entry.
    pub fn create_submission(
        &self,
        conversation_id: &str,
        input: &SubmitInput,
        status: &str,
    ) -> Result<(SubmissionRecord, bool), DurableError> {
        if let Some(request_id) = input.request_id.as_deref()
            && let Some(existing) = self.submission_by_request(conversation_id, request_id)?
        {
            return Ok((existing, true));
        }
        let known = self.known(conversation_id)?;
        let id =
            self.write(|commit| {
                if status == "queued" { commit.queue_input(known, input) } else { commit.start_input(known, input) }
            })
            .map_err(|error| self.report_err(error))?;
        let record = self.submission_by_id(id.unsigned_abs())?;
        let record =
            record.ok_or_else(|| DurableError::Storage("A saved message could not be read back.".to_owned()))?;
        Ok((record, false))
    }

    /// Give a waiting input its own turn: its entry joins the transcript and the turn is its.
    pub(super) fn start_queued(&self, conversation_id: &str, id: u64) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.start_queued(known, sql_id(id)))
    }

    /// Let a waiting input join the running turn.
    pub(super) fn join_run(&self, conversation_id: &str, id: u64) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.join_run(known, sql_id(id)))
    }

    /// Get a cut-off turn ready to go on for `id`.
    pub(super) fn resume_run(&self, conversation_id: &str, id: u64) -> Result<ResumePoint, DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.resume_run(known, sql_id(id)))
    }

    /// Settle submissions with one outcome, all or none.
    pub(super) fn settle(&self, conversation_id: &str, ids: &[u64], outcome: Outcome<'_>) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.settle(known, &sql_ids(ids), outcome))
    }

    pub(super) fn settle_unanswered(
        &self,
        conversation_id: &str,
        ids: &[u64],
        reason: &str,
    ) -> Result<(), DurableError> {
        self.settle(conversation_id, ids, Outcome::Unanswered { reason, detail: None })
    }

    /// Remember that a placed input was stopped while nothing was running.
    pub(super) fn request_abort(&self, conversation_id: &str, id: u64) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.request_abort(known, sql_id(id)))
    }

    /// Note that the model is about to be asked.
    pub(super) fn begin_request(
        &self,
        conversation_id: &str,
        model: Option<&DurableModelRef>,
    ) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.begin_request(known, model))
    }

    /// The request was cut off by a close. `partial` is what it had written.
    pub(super) fn suspend_request(&self, conversation_id: &str, partial: Option<&Value>) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| {
            if partial.is_some() {
                commit.save_partial(known, partial)?;
            }
            commit.suspend_request(known)
        })
    }

    /// Append an assistant message. `calls` are the ids and names of the tools it asks for: they are
    /// saved with it, before any of them can run. `answers` says it ends the turn.
    pub(super) fn append_answer(
        &self,
        conversation_id: &str,
        message: Value,
        calls: &[(String, String)],
        answers: bool,
    ) -> Result<EntryRecord, DurableError> {
        let known = self.known(conversation_id)?;
        let id = self.write(|commit| commit.save_answer(known, message, calls, answers))?;
        self.entry(&lock(&self.conn), known, id)
    }

    /// Append an answer and `next`, a user message the turn goes on with. With a message waiting for
    /// the Bot, only the answer. Returns the answer's entry and whether the turn goes on.
    pub(super) fn append_answer_and_ask(
        &self,
        conversation_id: &str,
        message: Value,
        next: &str,
    ) -> Result<(EntryRecord, bool), DurableError> {
        let known = self.known(conversation_id)?;
        let (id, goes_on) = self.write(|commit| commit.save_answer_and_ask(known, message, next))?;
        Ok((self.entry(&lock(&self.conn), known, id)?, goes_on))
    }

    /// The task that owns the running turn.
    pub(super) fn running_task(&self, conversation_id: &str) -> Result<Option<u64>, DurableError> {
        let known = self.known(conversation_id)?;
        pi_session::running_task(&lock(&self.conn), known)
    }

    /// Get a tool call ready to be answered.
    pub(super) fn open_call(
        &self,
        conversation_id: &str,
        place: CallPlace<'_>,
        replay: Option<ToolReplay>,
    ) -> Result<ToolCallState, DurableError> {
        let known = self.known(conversation_id)?;
        let conn = lock(&self.conn);
        let mut commit = Commit::begin(&conn)?;
        let (state, changed) = commit.open_call(known, place, replay)?;
        if changed {
            commit.finish()?;
        }
        Ok(state)
    }

    /// Save, right before a tool runs, that it may have had its effect from here on.
    pub(super) fn begin_tool(
        &self,
        conversation_id: &str,
        task: u64,
        arguments: &Value,
        replay: ToolReplay,
    ) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.begin_tool(known, task, arguments, replay))
    }

    /// Save what a running call has shown so far.
    pub(super) fn save_output(
        &self,
        conversation_id: &str,
        task: u64,
        shown: &ShownOutput,
    ) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.save_output(known, task, shown))
    }

    /// Save a tool call's result.
    pub(super) fn finish_tool(
        &self,
        conversation_id: &str,
        place: CallPlace<'_>,
        outcome: ToolOutcome,
    ) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.finish_tool(known, place, outcome)).map(drop)
    }

    /// The entry that ends the turn when every call of its finished round asked for that.
    pub(super) fn finished_round(&self, conversation_id: &str) -> Result<Option<u64>, DurableError> {
        let known = self.known(conversation_id)?;
        Ok(pi_session::finished_round(&lock(&self.conn), known)?.map(i64::unsigned_abs))
    }

    /// Tasks of the calls the running turn still waits on.
    pub(super) fn waiting_calls(&self, conversation_id: &str) -> Result<Vec<u64>, DurableError> {
        let known = self.known(conversation_id)?;
        pi_session::waiting_calls(&lock(&self.conn), known)
    }

    /// Mark what still runs as waiting to go on, for an orderly close.
    pub(super) fn park(&self, conversation_id: &str) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        pi_session::park(&lock(&self.conn), known)
    }

    /// The input a submission was created with, for work resumed after a restart.
    pub fn submission_input(&self, id: u64) -> Result<Option<SubmitInput>, DurableError> {
        pi_session::submission_input(&lock(&self.conn), &self.names, sql_id(id))
    }

    /// Inputs still waiting for their turn, oldest first.
    pub(super) fn queued_inputs(&self, conversation_id: &str) -> Result<Vec<(u64, SubmitInput)>, DurableError> {
        let queued = self.submissions_with_status(conversation_id, "queued")?;
        let mut waiting = Vec::with_capacity(queued.len());
        for row in queued.into_iter().filter(|row| row.sub_type == "input") {
            if let Some(input) = self.submission_input(row.id)? {
                waiting.push((row.id, input));
            }
        }
        Ok(waiting)
    }

    fn submissions(
        &self,
        condition: &str,
        values: impl rusqlite::Params,
    ) -> Result<Vec<SubmissionRecord>, DurableError> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare(&format!("SELECT record FROM submissions WHERE {condition} ORDER BY id"))
            .map_err(map_sqlite_err)?;
        let rows = statement.query_map(values, |row| row.get::<_, String>(0)).map_err(map_sqlite_err)?;
        rows.map(|raw| pi_session::submission_record(&conn, &self.names, &raw.map_err(map_sqlite_err)?)).collect()
    }

    /// Lookup a submission by id.
    pub fn submission_by_id(&self, id: u64) -> Result<Option<SubmissionRecord>, DurableError> {
        Ok(self.submissions("id = ?1", params![sql_id(id)])?.pop())
    }

    /// Lookup a submission by `(conversation_id, request_id)`.
    pub fn submission_by_request(
        &self,
        conversation_id: &str,
        request_id: &str,
    ) -> Result<Option<SubmissionRecord>, DurableError> {
        identity::check_request_id(request_id)?;
        let known = self.known(conversation_id)?;
        Ok(self.submissions("conversation_id = ?1 AND request_id = ?2", params![known, request_id])?.pop())
    }

    /// List submissions in `conversation_id` with a given status.
    pub fn submissions_with_status(
        &self,
        conversation_id: &str,
        status: &str,
    ) -> Result<Vec<SubmissionRecord>, DurableError> {
        let known = self.known(conversation_id)?;
        self.submissions("conversation_id = ?1 AND status = ?2", params![known, status])
    }

    pub(super) fn release_failed_request(&self, conversation_id: &str, request_id: &str) -> Result<bool, DurableError> {
        identity::check_request_id(request_id)?;
        let known = self.known(conversation_id)?;
        self.write(|commit| commit.release_failed(known, request_id))
    }

    pub(super) fn resent_entries(&self, conversation_id: &str) -> Result<HashSet<u64>, DurableError> {
        pi_session::resent_entries(&lock(&self.conn), self.known(conversation_id)?)
    }

    /// Atomically append a bookkeeping entry once per `request_id`.
    pub fn append_entry_once(
        &self,
        conversation_id: &str,
        request_id: &str,
        kind: &str,
        data: Value,
    ) -> Result<(), DurableError> {
        identity::check_request_id(request_id)?;
        let known = self.known(conversation_id)?;
        let conn = lock(&self.conn);
        let mut commit = Commit::begin(&conn)?;
        let exists: Option<i64> = conn
            .query_row(
                "SELECT id FROM submissions WHERE conversation_id = ?1 AND request_id = ?2",
                params![known, request_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if exists.is_some() {
            return Ok(());
        }
        commit.write_once(known, request_id, EntryDraft::new(kind, Some(data), Vec::new()))?;
        commit.finish()
    }

    /// Durable per-task memo: get existing or store `candidate`.
    pub fn memo_get_or_set(&self, task_id: u64, name: &str, candidate: &Value) -> Result<Value, DurableError> {
        let conn = lock(&self.conn);
        let mut commit = Commit::begin(&conn)?;
        if let Some(saved) = pi_session::memo(&conn, task_id, name)? {
            return Ok(saved);
        }
        commit.set_memo(task_id, name, candidate)?;
        commit.finish()?;
        Ok(candidate.clone())
    }

    /// Read a durable per-task memo without inserting.
    pub fn memo_get(&self, task_id: u64, name: &str) -> Result<Option<Value>, DurableError> {
        pi_session::memo(&lock(&self.conn), task_id, name)
    }

    /// Read all persisted documents for `conversation_id`.
    pub fn docs(&self, conversation_id: &str) -> Result<HashMap<String, Value>, DurableError> {
        let known = self.known(conversation_id)?;
        pi_session::scoped_docs(&lock(&self.conn), known, conversation_id)
    }

    /// Read one persisted document for `conversation_id`.
    pub fn doc(&self, conversation_id: &str, key: &str) -> Result<Option<Value>, DurableError> {
        let known = self.known(conversation_id)?;
        pi_session::read_doc_key(&lock(&self.conn), known, conversation_id, key)
    }

    /// Write a persisted document for `conversation_id`.
    pub fn set_doc(&self, conversation_id: &str, key: &str, value: &Value) -> Result<(), DurableError> {
        let known = self.known(conversation_id)?;
        self.write(|commit| pi_session::set_doc_key(commit, known, conversation_id, key, value))
    }

    /// Insert a new compaction task (`status = "pending"`).
    pub fn insert_compaction_task(&self, conversation_id: &str) -> Result<DurableTaskRecord, DurableError> {
        let known = self.known(conversation_id)?;
        let id = self.write(|commit| commit.create_compaction(known)).map_err(|error| self.report_err(error))?;
        Ok(DurableTaskRecord {
            id: id.unsigned_abs(),
            conversation_id: conversation_id.to_owned(),
            status: "pending".to_owned(),
            abort_requested: false,
        })
    }

    /// Update a compaction task's status (`"pending"`, `"running"`, `"terminal"`).
    pub fn update_compaction_task_status(&self, id: u64, status: &str) -> Result<(), DurableError> {
        self.write(|commit| commit.set_compaction_status(sql_id(id), status)).map_err(|error| self.report_err(error))
    }

    /// Look up a compaction task by id.
    pub fn compaction_task_by_id(&self, id: u64) -> Result<Option<DurableTaskRecord>, DurableError> {
        pi_session::compaction(&lock(&self.conn), &self.names, sql_id(id))
    }
}
