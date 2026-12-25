//! A turn in Pi's records: the `pi.generation` task that owns it, its inputs in `pi.live.run`, and
//! the inputs waiting behind it in `pi.inbox`.
//!
//! Each step leaves the state Pi's own scheduler would find there, so a turn cut off in one app can
//! be continued, answered or stopped in the other.

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Map, Value, json};

use super::commit::{Commit, EntryDraft, Head, Scope};
use super::docs::{OWN_DOC, checkpoint, open_children, open_tasks, task_status};
use super::tools::round_answer;
use super::{GENERATION_TASK, INBOX_DOC, ROOT, id_of, text, unreadable};
use crate::bot_execution::BOT_EXECUTION_DOC_KIND;
use crate::durable_harness::{
    ANSWER_HOOK_INPUT_KEY, ASSISTANT_ENTRY_KIND, DurableError, DurableModelRef, SubmitInput, USER_ENTRY_KIND,
    map_sqlite_err, user_message,
};

const GENERATION_VERSION: i64 = 3;

/// The turn `pi.live` says is running, or was when its process stopped.
#[derive(Debug, Clone)]
pub(super) struct Run {
    /// The generation that owns the turn now.
    pub(super) task: i64,
    /// The inputs it answers, the one it is named after first.
    pub(super) inputs: Vec<i64>,
    /// Tool rounds so far.
    pub(super) turns: i64,
}

/// How inputs end.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Outcome<'a> {
    /// Answered by this entry.
    Done(i64),
    Unanswered {
        reason: &'a str,
        detail: Option<&'a str>,
    },
}

/// Where a cut-off turn goes on from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResumePoint {
    /// Finish its open tool calls, then ask the model.
    Continue,
    /// This entry already answered it; only its inputs are still open.
    Answered(i64),
}

pub(super) fn prepare_checkpoint() -> Value {
    json!({ "phase": "prepare", "attempt": 1 })
}

fn phase(task: &Map<String, Value>) -> String {
    checkpoint(task).get("phase").and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn clear_presentation(live: &mut Map<String, Value>) {
    for key in ["generation", "tools", "nestedTools"] {
        live.shift_remove(key);
    }
}

impl Commit<'_> {
    // --- inbox ---

    fn inbox(&self, conversation: i64) -> Result<Vec<Value>, DurableError> {
        let mut inbox = self.object(INBOX_DOC, Scope::Conversation(conversation))?;
        match inbox.shift_remove("items") {
            Some(Value::Array(items)) => Ok(items),
            None => Ok(Vec::new()),
            Some(_) => Err(unreadable(INBOX_DOC)),
        }
    }

    fn put_inbox(&mut self, conversation: i64, items: Vec<Value>) -> Result<(), DurableError> {
        self.put_doc(INBOX_DOC, Scope::Conversation(conversation), None, &json!({ "items": items }))
    }

    /// Take these inputs out of the inbox. Returns the ones that were in it.
    fn take_from_inbox(&mut self, conversation: i64, ids: &[i64]) -> Result<Vec<Value>, DurableError> {
        let (taken, kept): (Vec<_>, Vec<_>) = self
            .inbox(conversation)?
            .into_iter()
            .partition(|item| item.get("id").and_then(Value::as_i64).is_some_and(|id| ids.contains(&id)));
        if !taken.is_empty() {
            self.put_inbox(conversation, kept)?;
        }
        Ok(taken)
    }

    /// Place the writes the Electron app queued behind a turn, as it does at the next boundary.
    fn place_writes(&mut self, conversation: i64) -> Result<(), DurableError> {
        let (writes, kept): (Vec<_>, Vec<_>) =
            self.inbox(conversation)?.into_iter().partition(|item| item.get("mode") == Some(&json!("write")));
        if writes.is_empty() {
            return Ok(());
        }
        for write in &writes {
            let what = "a waiting note";
            let id = write.get("id").and_then(Value::as_i64).ok_or_else(|| unreadable(what))?;
            let draft = write.get("entry").and_then(Value::as_object).ok_or_else(|| unreadable(what))?;
            let mut record = self.submission(id)?.ok_or_else(|| unreadable(what))?;
            let start: Option<i64> = self
                .conn()
                .query_row(
                    "SELECT head FROM entries WHERE conversation_id = ?1 AND head IS NOT NULL ORDER BY id DESC LIMIT 1",
                    params![conversation],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let head = match draft.get("head") {
                None => Head::None,
                Some(Value::String(own)) if own == "self" => Head::Itself,
                Some(head) => Head::Entry(head.as_i64().ok_or_else(|| unreadable(what))?),
            };
            if matches!(head, Head::Entry(head) if start.is_some_and(|start| head < start)) {
                record.insert("status".to_owned(), json!("unanswered"));
                record.insert("reason".to_owned(), json!("stale"));
            } else {
                let mut entry = EntryDraft::new(
                    text(draft, "kind").ok_or_else(|| unreadable(what))?,
                    draft.get("data").cloned(),
                    draft.get("model").and_then(Value::as_array).cloned().unwrap_or_default(),
                );
                entry.head = head;
                let entry = self.append_entry(conversation, entry)?;
                record.insert("status".to_owned(), json!("done"));
                record.insert("entry".to_owned(), json!(entry));
            }
            self.update_submission(id, &record)?;
        }
        self.put_inbox(conversation, kept)
    }

    // --- admission ---

    /// Save an input that waits for the running turn.
    pub(crate) fn queue_input(&mut self, conversation: i64, input: &SubmitInput) -> Result<i64, DurableError> {
        let id = self.insert_submission(conversation, None, submission(input, "queued"))?;
        let mode = if input.when_busy.as_deref() == Some("steer") { "steer" } else { "followUp" };
        let mut item = json!({ "id": id, "mode": mode, "content": input.content });
        if input.entry_kind.is_some() || input.entry_data.is_some() {
            item["entry"] = json!({ "kind": input.entry_kind.as_deref().unwrap_or(USER_ENTRY_KIND) });
            if let Some(data) = &input.entry_data {
                item["entry"]["data"] = data.clone();
            }
        }
        let mut items = self.inbox(conversation)?;
        items.push(item);
        self.put_inbox(conversation, items)?;
        Ok(id)
    }

    /// Save an input and start a turn for it, in one step.
    pub(crate) fn start_input(&mut self, conversation: i64, input: &SubmitInput) -> Result<i64, DurableError> {
        self.start_saved_input(conversation, input, sent_message(&input.content))
    }

    /// [`Self::start_input`] for an input another store already kept as `message`.
    pub(super) fn start_saved_input(
        &mut self,
        conversation: i64,
        input: &SubmitInput,
        message: Value,
    ) -> Result<i64, DurableError> {
        self.place_writes(conversation)?;
        let entry = self.append_entry(
            conversation,
            EntryDraft::new(
                input.entry_kind.as_deref().unwrap_or(USER_ENTRY_KIND),
                input.entry_data.clone(),
                vec![message],
            ),
        )?;
        let mut record = submission(input, "placed");
        record.insert("entry".to_owned(), json!(entry));
        let id = self.insert_submission(conversation, None, record)?;
        self.begin_run(conversation, id, entry)?;
        Ok(id)
    }

    /// Give a waiting input its own turn.
    pub(crate) fn start_queued(&mut self, conversation: i64, id: i64) -> Result<(), DurableError> {
        self.place_writes(conversation)?;
        let entry = self.place_queued(conversation, id)?;
        self.begin_run(conversation, id, entry)
    }

    /// Let a waiting input join the running turn.
    pub(crate) fn join_run(&mut self, conversation: i64, id: i64) -> Result<(), DurableError> {
        self.place_queued(conversation, id)?;
        let mut live = self.live(conversation)?;
        let Some(mut run) = Run::of(&live) else { return Err(unreadable("no turn is running")) };
        run.inputs.push(id);
        live["run"]["inputs"] = json!(run.inputs);
        // The answer or tool round before it is over. Saved so, the turn could end with that answer.
        if self.round_is_over(&live, &run)? {
            self.next_generation(conversation, &mut live, &run)?;
        }
        self.put_live(conversation, live)
    }

    fn place_queued(&mut self, conversation: i64, id: i64) -> Result<i64, DurableError> {
        let what = "a waiting message has no text";
        let item = self.take_from_inbox(conversation, &[id])?.pop().ok_or_else(|| unreadable(what))?;
        let content = item.get("content").ok_or_else(|| unreadable(what))?;
        let own = item.get("entry").and_then(Value::as_object);
        let entry = self.append_entry(
            conversation,
            EntryDraft::new(
                own.and_then(|own| text(own, "kind")).unwrap_or(USER_ENTRY_KIND),
                own.and_then(|own| own.get("data")).cloned(),
                vec![sent_message(content)],
            ),
        )?;
        let mut record = self.submission(id)?.ok_or_else(|| unreadable(what))?;
        record.insert("status".to_owned(), json!("placed"));
        record.insert("entry".to_owned(), json!(entry));
        self.update_submission(id, &record)?;
        Ok(entry)
    }

    /// Start a turn for `id`. Inputs an earlier turn left open stay open behind it.
    fn begin_run(&mut self, conversation: i64, id: i64, entry: i64) -> Result<(), DurableError> {
        let mut live = self.live(conversation)?;
        let mut inputs = vec![id];
        if let Some(run) = Run::of(&live) {
            self.convert_partial(conversation, &mut live, Some(run.task))?;
            self.put_binding_aside(conversation, &run)?;
            self.end_task(conversation, run.task, &json!({ "status": "aborted" }))?;
            inputs.extend(run.inputs.iter().filter(|input| **input != id));
        }
        let task = self.create_generation(conversation)?;
        clear_presentation(&mut live);
        live.shift_remove("runFailure");
        live.insert("run".to_owned(), json!({ "taskId": task, "inputs": inputs, "turns": 0, "first": entry }));
        self.put_live(conversation, live)
    }

    fn create_generation(&mut self, conversation: i64) -> Result<i64, DurableError> {
        self.create_task(conversation, GENERATION_TASK, GENERATION_VERSION, json!({}), None, prepare_checkpoint())
    }

    // --- the turn ---

    fn generation(&self, run: &Run) -> Result<Map<String, Value>, DurableError> {
        self.task(run.task)?.ok_or_else(|| unreadable("its turn has no task"))
    }

    /// Hand the turn to a new generation, as Pi does after every tool round.
    fn next_generation(
        &mut self,
        conversation: i64,
        live: &mut Map<String, Value>,
        run: &Run,
    ) -> Result<i64, DurableError> {
        let old = self.generation(run)?;
        let saved = checkpoint(&old);
        let entry = id_of(&saved, "assistant").or_else(|| id_of(&saved, "answer"));
        let next = self.create_generation(conversation)?;
        if let Some(Value::Object(mut binding)) = self.doc(BOT_EXECUTION_DOC_KIND, Scope::Task(run.task), None)? {
            binding.insert("sourceInputs".to_owned(), json!(run.inputs));
            self.put_doc(BOT_EXECUTION_DOC_KIND, Scope::Task(next), None, &Value::Object(binding))?;
        }
        self.end_task(conversation, run.task, &json!({ "status": "completed", "result": { "entryId": entry } }))?;
        clear_presentation(live);
        if let Some(run) = live.get_mut("run").and_then(Value::as_object_mut) {
            run.shift_remove("yield");
            run.insert("taskId".to_owned(), json!(next));
        }
        Ok(next)
    }

    /// Note that the model is being asked. Cut off here, the attempt counts as failed in either app.
    pub(crate) fn begin_request(
        &mut self,
        conversation: i64,
        model: Option<&DurableModelRef>,
    ) -> Result<(), DurableError> {
        let mut live = self.live(conversation)?;
        let Some(run) = Run::of(&live) else { return Ok(()) };
        let mut task = run.task;
        if !matches!(phase(&self.generation(&run)?).as_str(), "prepare" | "request") {
            task = self.next_generation(conversation, &mut live, &run)?;
        }
        let checkpoint = match model {
            Some(model) => json!({
                "phase": "request",
                "attempt": 1,
                "model": { "provider": model.provider, "modelId": model.model_id },
                "thinkingLevel": "off",
                "streamOptions": {},
                "cutoff": self.latest_entry(conversation)?,
            }),
            None => prepare_checkpoint(),
        };
        let record = self.task(task)?.ok_or_else(|| unreadable("its turn has no task"))?;
        self.set_task_state(record, json!({ "status": "running", "checkpoint": checkpoint }))?;
        live.insert("generation".to_owned(), json!({ "attempt": 1 }));
        self.put_live(conversation, live)
    }

    /// Save the answer as far as it has come, or drop what was saved of it.
    pub(crate) fn save_partial(&mut self, conversation: i64, message: Option<&Value>) -> Result<(), DurableError> {
        let mut live = self.live(conversation)?;
        if !live.contains_key("run") {
            return Ok(());
        }
        let generation = live.entry("generation").or_insert_with(|| json!({ "attempt": 1 }));
        let generation = generation.as_object_mut().ok_or_else(|| unreadable("pi.live"))?;
        match message {
            Some(message) => generation.insert("message".to_owned(), message.clone()),
            None => generation.shift_remove("message"),
        };
        self.put_live(conversation, live)
    }

    /// Keep what a cut-off answer had written as an aborted entry (`convertPartial`).
    fn convert_partial(
        &mut self,
        conversation: i64,
        live: &mut Map<String, Value>,
        by_task: Option<i64>,
    ) -> Result<(), DurableError> {
        let Some(mut generation) = live.shift_remove("generation") else { return Ok(()) };
        let Some(message) = generation.get_mut("message").filter(|message| message.is_object()) else {
            return Ok(());
        };
        let mut message = message.take();
        message["stopReason"] = json!("aborted");
        self.append_assistant(conversation, message, by_task)?;
        Ok(())
    }

    /// The request ended without an answer that counts and the turn is not over: the next app to
    /// continue it asks again.
    pub(crate) fn suspend_request(&mut self, conversation: i64) -> Result<(), DurableError> {
        let mut live = self.live(conversation)?;
        let Some(run) = Run::of(&live) else { return Ok(()) };
        let record = self.generation(&run)?;
        if phase(&record) != "request" {
            return Ok(());
        }
        self.convert_partial(conversation, &mut live, Some(run.task))?;
        self.set_task_state(record, json!({ "status": "pending", "checkpoint": prepare_checkpoint() }))?;
        self.put_live(conversation, live)
    }

    fn append_assistant(
        &mut self,
        conversation: i64,
        message: Value,
        by_task: Option<i64>,
    ) -> Result<i64, DurableError> {
        let message = whole_message(message);
        let named = |key: &str| message.get(key).and_then(Value::as_str).unwrap_or_default();
        let model = format!("{}/{}", named("provider"), named("model"));
        if model != "/"
            && let Some(usage) = message.get("usage")
        {
            self.record_usage(conversation, "models", &model, usage)?;
        }
        let mut entry = EntryDraft::new(ASSISTANT_ENTRY_KIND, None, vec![message]);
        entry.by_task = by_task;
        self.append_entry(conversation, entry)
    }

    /// Save a finished model message. `calls` are the ids and names of the tools it asks for; with
    /// none, `answers` says whether it ends the turn or is only kept as what the model said.
    pub(crate) fn save_answer(
        &mut self,
        conversation: i64,
        message: Value,
        calls: &[(String, String)],
        answers: bool,
    ) -> Result<i64, DurableError> {
        let mut live = self.live(conversation)?;
        let run = Run::of(&live);
        let entry = self.append_assistant(conversation, message, run.as_ref().map(|run| run.task))?;
        live.shift_remove("generation");
        if let Some(run) = &run {
            if !calls.is_empty() {
                self.start_round(conversation, &mut live, run, entry, calls)?;
            } else if answers {
                // Settling is a step of its own. Until it lands, this says the answer stands.
                live["run"]["yield"] = json!({ "answer": entry, "tasks": [] });
                let answered = json!({ "phase": "yield", "answer": entry, "tasks": [] });
                let record = self.generation(run)?;
                self.set_task_state(record, json!({ "status": "pending", "checkpoint": answered }))?;
            }
        }
        self.put_live(conversation, live)?;
        Ok(entry)
    }

    /// Save an answer and `next`, a user message the turn goes on with (`concludeAnswer`). An input
    /// that waits is answered instead. Returns the answer's entry and whether the turn goes on.
    pub(crate) fn save_answer_and_ask(
        &mut self,
        conversation: i64,
        message: Value,
        next: &str,
    ) -> Result<(i64, bool), DurableError> {
        let answer = self.save_answer(conversation, message, &[], true)?;
        let mut live = self.live(conversation)?;
        let Some(run) = Run::of(&live) else { return Ok((answer, false)) };
        if self.inbox(conversation)?.iter().any(|item| item.get("mode") != Some(&json!("write"))) {
            return Ok((answer, false));
        }
        self.place_writes(conversation)?;
        let by_hook = json!({ (ANSWER_HOOK_INPUT_KEY): true });
        let entry = EntryDraft::new(USER_ENTRY_KIND, Some(by_hook), vec![sent_message(&json!(next))]);
        self.append_entry(conversation, entry)?;
        live["run"]["turns"] = json!(0);
        self.next_generation(conversation, &mut live, &run)?;
        self.put_live(conversation, live)?;
        Ok((answer, true))
    }

    // --- endings ---

    /// End inputs, and the turn once none of its inputs is open.
    pub(crate) fn settle(&mut self, conversation: i64, ids: &[i64], outcome: Outcome<'_>) -> Result<(), DurableError> {
        let mut live = self.live(conversation)?;
        let run = Run::of(&live);
        for id in ids {
            let Some(mut record) = self.submission(*id)? else { continue };
            for key in ["answer", "reason", "detail"] {
                record.shift_remove(key);
            }
            match outcome {
                Outcome::Done(answer) => {
                    record.insert("status".to_owned(), json!("done"));
                    record.insert("answer".to_owned(), json!(answer));
                }
                Outcome::Unanswered { reason, detail } => {
                    record.insert("status".to_owned(), json!("unanswered"));
                    record.insert("reason".to_owned(), json!(reason));
                    if let Some(detail) = detail {
                        record.insert("detail".to_owned(), json!(detail));
                    }
                }
            }
            if let Some(run) = run.as_ref().filter(|run| run.inputs.contains(id)) {
                record.insert("toolsStarted".to_owned(), json!(run.turns > 0));
            }
            self.update_submission(*id, &record)?;
        }
        self.take_from_inbox(conversation, ids)?;
        let Some(run) = run.filter(|run| run.inputs.iter().any(|input| ids.contains(input))) else { return Ok(()) };
        if run.inputs.first().is_some_and(|first| ids.contains(first)) {
            self.put_binding_aside(conversation, &run)?;
        }
        let open: Vec<i64> = run.inputs.iter().copied().filter(|input| !ids.contains(input)).collect();
        if !open.is_empty() {
            self.rewind(conversation, &mut live, &run)?;
            live["run"]["inputs"] = json!(open);
            return self.put_live(conversation, live);
        }
        self.end_run(conversation, live, &run, outcome)?;
        self.place_writes(conversation)
    }

    fn end_run(
        &mut self,
        conversation: i64,
        mut live: Map<String, Value>,
        run: &Run,
        outcome: Outcome<'_>,
    ) -> Result<(), DurableError> {
        let ended = live.shift_remove("run");
        clear_presentation(&mut live);
        let ending = match outcome {
            Outcome::Done(answer) => json!({ "status": "completed", "result": { "entryId": answer } }),
            Outcome::Unanswered { reason, detail } => {
                let mut failure = json!({ "taskId": run.task, "inputs": run.inputs, "reason": reason });
                if let Some(detail) = detail {
                    failure["detail"] = json!(detail);
                }
                if let Some(first) = ended.as_ref().and_then(|run| run.get("first")) {
                    failure["first"] = first.clone();
                }
                live.insert("runFailure".to_owned(), failure);
                if reason == "aborted" {
                    json!({ "status": "aborted" })
                } else {
                    let error = json!({ "message": detail.unwrap_or(reason), "detail": { "reason": reason } });
                    json!({ "status": "failed", "error": error })
                }
            }
        };
        self.end_task(conversation, run.task, &ending)?;
        self.put_live(conversation, live)
    }

    /// End a task and whatever it still owns.
    pub(super) fn end_task(&mut self, conversation: i64, id: i64, outcome: &Value) -> Result<(), DurableError> {
        for child in open_children(self.conn(), conversation, id)? {
            self.end_task(conversation, child, &json!({ "status": "aborted" }))?;
        }
        match self.task(id)? {
            Some(record) if task_status(&record) != "terminal" => {
                self.set_task_state(record, json!({ "status": "terminal", "outcome": outcome }))
            }
            _ => Ok(()),
        }
    }

    /// Take a turn back to before its next model request.
    fn rewind(&mut self, conversation: i64, live: &mut Map<String, Value>, run: &Run) -> Result<(), DurableError> {
        self.convert_partial(conversation, live, Some(run.task))?;
        for child in open_children(self.conn(), conversation, run.task)? {
            self.end_task(conversation, child, &json!({ "status": "aborted" }))?;
            if let Some(compactions) = live.get_mut("compactions").and_then(Value::as_array_mut) {
                compactions.retain(|status| status.get("taskId") != Some(&json!(child)));
                if compactions.is_empty() {
                    live.shift_remove("compactions");
                }
            }
        }
        clear_presentation(live);
        if let Some(run) = live.get_mut("run").and_then(Value::as_object_mut) {
            run.shift_remove("yield");
        }
        let mut record = self.generation(run)?;
        record.insert("abortRequested".to_owned(), json!(false));
        self.set_task_state(record, json!({ "status": "pending", "checkpoint": prepare_checkpoint() }))
    }

    /// Keep the first input's binding under its own name when the turn no longer carries it.
    fn put_binding_aside(&mut self, conversation: i64, run: &Run) -> Result<(), DurableError> {
        let scope = Scope::Task(run.task);
        if let Some(first) = run.inputs.first()
            && let Some(binding) = self.doc(BOT_EXECUTION_DOC_KIND, scope, None)?
        {
            let name = format!("{BOT_EXECUTION_DOC_KIND}:{first}");
            self.put_doc(OWN_DOC, Scope::Conversation(conversation), Some(&name), &binding)?;
            self.retire_doc(BOT_EXECUTION_DOC_KIND, scope, None)?;
        }
        Ok(())
    }

    /// Mark the turn that serves this input as stopped. Whichever app continues it only ends it.
    pub(crate) fn request_abort(&mut self, conversation: i64, id: i64) -> Result<(), DurableError> {
        let Some(run) = Run::of(&self.live(conversation)?).filter(|run| run.inputs.contains(&id)) else {
            return Ok(());
        };
        let mut marked = vec![run.task];
        while let Some(task) = marked.pop() {
            marked.extend(open_children(self.conn(), conversation, task)?);
            if let Some(mut record) = self.task(task)? {
                record.insert("abortRequested".to_owned(), json!(true));
                self.put_task(&record)?;
            }
        }
        Ok(())
    }

    // --- resuming ---

    /// Get a cut-off turn ready to go on, answering `first` before anything else it serves.
    pub(crate) fn resume_run(&mut self, conversation: i64, first: i64) -> Result<ResumePoint, DurableError> {
        let mut live = self.live(conversation)?;
        let Some(mut run) = Run::of(&live).filter(|run| run.inputs.contains(&first)) else {
            let entry = self.submission(first)?.and_then(|record| id_of(&record, "entry"));
            self.begin_run(conversation, first, entry.ok_or_else(|| unreadable("a message has no entry"))?)?;
            return Ok(ResumePoint::Continue);
        };
        if run.inputs.first() != Some(&first) {
            self.put_binding_aside(conversation, &run)?;
            run.inputs.retain(|input| *input != first);
            run.inputs.insert(0, first);
            live["run"]["inputs"] = json!(run.inputs);
        }
        let record = self.generation(&run)?;
        let saved = checkpoint(&record);
        let mut point = ResumePoint::Continue;
        match text(&saved, "phase") {
            // A deferred answer is asked for again: this app cannot collect one it did not order.
            Some("prepare" | "request" | "retry" | "poll") => {
                let aborted = record.get("abortRequested").cloned();
                self.rewind(conversation, &mut live, &run)?;
                if aborted == Some(json!(true))
                    && let Some(mut record) = self.task(run.task)?
                {
                    record.insert("abortRequested".to_owned(), json!(true));
                    self.put_task(&record)?;
                }
            }
            Some("tools") => {
                if let Some(answer) = round_answer(self.conn(), &live, &saved)? {
                    point = ResumePoint::Answered(answer);
                }
            }
            Some("yield") if super::ids_of(saved.get("tasks")).is_empty() => {
                point = ResumePoint::Answered(id_of(&saved, "answer").ok_or_else(|| unreadable("its answer"))?);
            }
            _ => {
                return Err(DurableError::Other(
                    "This Bot's last turn stopped at a step this version of Aiden cannot continue. Stop it, then ask again."
                        .to_owned(),
                ));
            }
        }
        self.put_live(conversation, live)?;
        Ok(point)
    }

    fn round_is_over(&self, live: &Map<String, Value>, run: &Run) -> Result<bool, DurableError> {
        Ok(match phase(&self.generation(run)?).as_str() {
            "yield" => true,
            "tools" => {
                let slots = live.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
                slots.iter().all(|slot| slot.get("status") == Some(&json!("done")))
            }
            _ => false,
        })
    }
}

/// The task that owns the running turn.
pub(crate) fn running_task(conn: &Connection, conversation: i64) -> Result<Option<u64>, DurableError> {
    Ok(Run::of(&super::docs::live(conn, conversation)?).map(|run| run.task.unsigned_abs()))
}

/// What the person sent, kept in the form it was sent in: Pi saves plain text as a string.
fn sent_message(content: &Value) -> Value {
    let mut message = user_message(content);
    if content.is_string() {
        message["content"] = content.clone();
    }
    message
}

fn submission(input: &SubmitInput, status: &str) -> Map<String, Value> {
    let mut record = Map::new();
    if let Some(request_id) = &input.request_id {
        record.insert("requestId".to_owned(), json!(request_id));
    }
    record.insert("type".to_owned(), json!(input.sub_type));
    record.insert("status".to_owned(), json!(status));
    record
}

/// A message with every field Pi reads from its kind. What it already says is left alone.
pub(super) fn whole_message(mut message: Value) -> Value {
    let role = message.get("role").and_then(Value::as_str).map(str::to_owned);
    let Some(fields) = message.as_object_mut() else { return message };
    let mut fill = |key: &str, value: Value| {
        fields.entry(key).or_insert(value);
    };
    match role.as_deref() {
        Some("system") => fill("content", json!("")),
        Some("assistant") => {
            fill("content", json!([]));
            for key in ["api", "provider", "model"] {
                fill(key, json!(""));
            }
            let cost = json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 });
            fill(
                "usage",
                json!({
                    "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": cost
                }),
            );
            fill("stopReason", json!("stop"));
        }
        _ => {}
    }
    message
}

/// Bring a file whose process died to where its work can go on, as Pi does when it opens one.
pub(super) fn recover(conn: &Connection) -> Result<(), DurableError> {
    let mut commit = Commit::begin(conn)?;
    let mut changed = false;
    let conversations: Vec<i64> = {
        let mut statement = conn
            .prepare("SELECT DISTINCT conversation_id FROM tasks WHERE status = 'running'")
            .map_err(map_sqlite_err)?;
        let rows = statement.query_map([], |row| row.get(0)).map_err(map_sqlite_err)?;
        rows.collect::<Result<_, _>>().map_err(map_sqlite_err)?
    };
    for conversation in conversations {
        for mut record in open_tasks(conn, conversation)? {
            if task_status(&record) != "running" {
                continue;
            }
            let restarts = id_of(&record, "restarts").unwrap_or(0) + 1;
            record.insert("restarts".to_owned(), json!(restarts));
            record.insert("state".to_owned(), json!({ "status": "pending", "checkpoint": checkpoint(&record) }));
            commit.put_task(&record)?;
            changed = true;
        }
        if conversation == ROOT {
            commit.suspend_request(conversation)?;
        }
    }
    // Nothing was cut off: leave the file as it was.
    if changed { commit.finish() } else { Ok(()) }
}

/// Mark what still runs as waiting to go on, for an orderly close.
pub(crate) fn park(conn: &Connection, conversation: i64) -> Result<(), DurableError> {
    let mut commit = Commit::begin(conn)?;
    commit.suspend_request(conversation)?;
    for mut record in open_tasks(commit.conn(), conversation)? {
        if task_status(&record) == "running" {
            record.insert("state".to_owned(), json!({ "status": "pending", "checkpoint": checkpoint(&record) }));
            commit.put_task(&record)?;
        }
    }
    commit.finish()
}
