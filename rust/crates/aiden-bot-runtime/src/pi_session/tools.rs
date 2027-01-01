//! Tool rounds in Pi's records: one `pi.tool` task per call, started one after another as Pi runs a
//! sequential round, and the memos a call keeps across a restart.

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

use super::commit::{Commit, EntryDraft, Scope};
use super::docs::{checkpoint, task, task_status};
use super::runs::Run;
use super::{ROOT, TOOL_TASK, id_of, ids_of, text, unreadable};
use crate::bot_execution::BOT_EXECUTION_DOC_KIND;
use crate::durable_harness::{
    DurableError, ShownOutput, TOOL_RESULT_ENTRY_KIND, TOOL_STARTED_MEMO, ToolReplay, map_sqlite_err,
};

const TOOL_VERSION: i64 = 4;
/// Memos of the calls a running tool makes itself, on that tool's task.
const NESTED_MEMOS_DOC: &str = "aiden.nested-memos";
/// Memos of anything that is not an open task.
const OWN_MEMOS_DOC: &str = "aiden.native-memos";
/// On a call's checkpoint, `safe` when this app may start it over although `replay` tells Pi not to.
const OWN_REPLAY: &str = "aiden.replay";
const NESTED_CALL: u64 = 1 << 63;
const DETACHED_CALL: u64 = 1 << 62;

/// Which call of which message.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CallPlace<'a> {
    pub(crate) assistant: i64,
    pub(crate) index: usize,
    pub(crate) call_id: &'a str,
}

/// What is known of a call before it is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToolCallState {
    /// The task its memos belong to.
    pub(crate) task: u64,
    /// It began before its process stopped, and running it again could repeat what it did.
    pub(crate) spent: bool,
    /// The request did not offer this tool.
    pub(crate) unoffered: bool,
}

pub(crate) struct ToolOutcome {
    pub(crate) name: String,
    pub(crate) is_error: bool,
    pub(crate) content: Vec<Value>,
    pub(crate) details: Option<Value>,
    pub(crate) usage: Option<Value>,
    pub(crate) diagnostics: Vec<Value>,
    pub(crate) terminate: bool,
    /// Why it has no result of its own, when it was cut off.
    pub(crate) interrupted: Option<String>,
}

fn slots(live: &mut Map<String, Value>) -> &mut [Value] {
    live.get_mut("tools").and_then(Value::as_array_mut).map(Vec::as_mut_slice).unwrap_or_default()
}

fn slot_task(slot: &Value) -> Option<i64> {
    slot.get("taskId").and_then(Value::as_i64)
}

/// A call the running turn's round does not list, such as one of a transcript that was only appended to.
fn detached(place: CallPlace<'_>) -> ToolCallState {
    let index = u64::try_from(place.index).unwrap_or(u64::MAX) & 0xfff;
    let task = DETACHED_CALL | (place.assistant.unsigned_abs() << 12) | index;
    ToolCallState { task, spent: false, unoffered: false }
}

impl Commit<'_> {
    /// The round of `place` in the running turn: its generation, and the call's slot number.
    fn round(
        &self,
        live: &mut Map<String, Value>,
        place: CallPlace<'_>,
    ) -> Result<Option<(Run, Map<String, Value>)>, DurableError> {
        let Some(run) = Run::of(live) else { return Ok(None) };
        let Some(generation) = self.task(run.task)? else { return Ok(None) };
        let saved = checkpoint(&generation);
        let same = text(&saved, "phase") == Some("tools")
            && id_of(&saved, "assistant") == Some(place.assistant)
            && slots(live).get(place.index).and_then(|slot| slot.get("callId")) == Some(&json!(place.call_id));
        Ok(same.then_some((run, generation)))
    }

    pub(super) fn start_round(
        &mut self,
        conversation: i64,
        live: &mut Map<String, Value>,
        run: &Run,
        assistant: i64,
        calls: &[(String, String)],
    ) -> Result<(), DurableError> {
        let slots: Vec<Value> =
            calls.iter().map(|(id, name)| json!({ "callId": id, "name": name, "status": "pending" })).collect();
        live.shift_remove("nestedTools");
        live.insert("tools".to_owned(), Value::Array(slots));
        live["run"]["turns"] = json!(run.turns + 1);
        let pending: Vec<&str> = calls.iter().map(|(id, _)| id.as_str()).collect();
        let saved = json!({ "phase": "tools", "assistant": assistant, "tools": [], "pending": pending });
        let generation = self.task(run.task)?.ok_or_else(|| unreadable("its turn has no task"))?;
        self.start_call(conversation, live, run, generation, saved, 0)?;
        Ok(())
    }

    /// Give call `index` its task and let the turn wait for it.
    fn start_call(
        &mut self,
        conversation: i64,
        live: &mut Map<String, Value>,
        run: &Run,
        generation: Map<String, Value>,
        mut saved: Value,
        index: usize,
    ) -> Result<i64, DurableError> {
        let missing = || unreadable("a tool call");
        let slot = slots(live).get_mut(index).and_then(Value::as_object_mut).ok_or_else(missing)?;
        let call_id = text(slot, "callId").ok_or_else(missing)?.to_owned();
        let mut input = json!({ "kind": "model", "assistant": saved["assistant"], "callId": call_id });
        if slot.get("unoffered") == Some(&json!(true)) {
            input["unoffered"] = json!(true);
        }
        let id =
            self.create_task(conversation, TOOL_TASK, TOOL_VERSION, input, Some(run.task), json!({ "phase": "call" }))?;
        slot.insert("taskId".to_owned(), json!(id));
        let mut tools = ids_of(saved.get("tools"));
        tools.push(id);
        saved["tools"] = json!(tools);
        remove_pending(&mut saved, &call_id);
        // The Electron app runs no tool whose execution binding is missing.
        if let Some(Value::Object(binding)) = self.doc(BOT_EXECUTION_DOC_KIND, Scope::Task(run.task), None)? {
            let child: Map<String, Value> = binding
                .into_iter()
                .filter(|(key, _)| matches!(key.as_str(), "claimId" | "requestId" | "sourceInputs"))
                .collect();
            self.put_doc(BOT_EXECUTION_DOC_KIND, Scope::Task(id), None, &Value::Object(child))?;
        }
        let waiting = json!({ "status": "waiting", "checkpoint": saved, "on": [id], "policy": "allSettled" });
        self.set_task_state(generation, waiting)?;
        Ok(id)
    }

    /// Get a call ready to be answered, and say whether that had to be saved.
    pub(crate) fn open_call(
        &mut self,
        conversation: i64,
        place: CallPlace<'_>,
        replay: Option<ToolReplay>,
    ) -> Result<(ToolCallState, bool), DurableError> {
        let mut live = self.live(conversation)?;
        let Some((run, generation)) = self.round(&mut live, place)? else {
            let mut state = detached(place);
            state.spent =
                replay != Some(ToolReplay::Safe) && memo(self.conn(), state.task, TOOL_STARTED_MEMO)?.is_some();
            return Ok((state, false));
        };
        let slot = &slots(&mut live)[place.index];
        let unoffered = slot.get("unoffered") == Some(&json!(true));
        if let Some(id) = slot_task(slot) {
            let spent = self.is_spent(conversation, id, replay)?;
            return Ok((ToolCallState { task: id.unsigned_abs(), spent, unoffered }, false));
        }
        let saved = Value::Object(checkpoint(&generation));
        let id = self.start_call(conversation, &mut live, &run, generation, saved, place.index)?;
        self.put_live(conversation, live)?;
        Ok((ToolCallState { task: id.unsigned_abs(), spent: false, unoffered }, true))
    }

    /// Whether a started call must not run again: its own word and the tool's must both be `safe`.
    fn is_spent(&self, conversation: i64, id: i64, replay: Option<ToolReplay>) -> Result<bool, DurableError> {
        let Some(record) = self.task(id)? else { return Ok(true) };
        if text(&record, "kind") != Some(TOOL_TASK) || task_status(&record) == "terminal" {
            return Ok(true);
        }
        let saved = checkpoint(&record);
        match text(&saved, "phase") {
            Some("call") => return Ok(false),
            Some("execute") if !saved.contains_key("wake") => {}
            _ => return Ok(true),
        }
        let began_safe = ["replay", OWN_REPLAY].iter().any(|key| text(&saved, key) == Some("safe"));
        if !began_safe || replay != Some(ToolReplay::Safe) {
            return Ok(true);
        }
        // Calls the Electron app made from inside this one are not in our memos, so they would repeat.
        let made_elsewhere: bool = self
            .conn()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM tasks WHERE conversation_id = ?1 AND json_extract(record, '$.owner') = ?2)",
                params![conversation, id],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        Ok(made_elsewhere)
    }

    /// Save, right before a tool runs, that it may have had its effect from here on.
    pub(crate) fn begin_tool(
        &mut self,
        conversation: i64,
        id: u64,
        arguments: &Value,
        replay: ToolReplay,
    ) -> Result<(), DurableError> {
        let open = open_task(self.conn(), id)?;
        let Some(record) = open else { return self.set_memo(id, TOOL_STARTED_MEMO, &Value::Bool(true)) };
        let task = id_of(&record, "id");
        // Calls an earlier attempt made stay in its memos, so the Electron app must not start it over.
        let made_calls = super::docs::live_docs(self.conn(), Scope::Task(task.unwrap_or_default()))?
            .iter()
            .any(|(_, doc)| text(doc, "kind") == Some(NESTED_MEMOS_DOC));
        let safe = replay == ToolReplay::Safe;
        let mut saved = json!({ "phase": "execute", "arguments": arguments, "replay": "unsafe" });
        if safe {
            saved[if made_calls { OWN_REPLAY } else { "replay" }] = json!("safe");
        }
        self.set_task_state(record, json!({ "status": "running", "checkpoint": saved }))?;
        let mut live = self.live(conversation)?;
        if let Some(slot) = slots(&mut live).iter_mut().find(|slot| slot_task(slot) == task) {
            slot["status"] = json!("running");
            self.put_live(conversation, live)?;
        }
        Ok(())
    }

    /// Put what a running call has shown so far where Pi keeps it. A call made inside another has no
    /// such place.
    pub(crate) fn save_output(&mut self, conversation: i64, id: u64, shown: &ShownOutput) -> Result<(), DurableError> {
        let mut live = self.live(conversation)?;
        let Ok(id) = i64::try_from(id) else { return Ok(()) };
        let Some(slot) = slots(&mut live).iter_mut().find(|slot| slot_task(slot) == Some(id)) else { return Ok(()) };
        slot["output"] = json!(shown.text);
        if shown.dropped_bytes > 0 {
            slot["droppedBytes"] = json!(shown.dropped_bytes);
            slot["droppedLines"] = json!(shown.dropped_lines);
        }
        self.put_live(conversation, live)
    }

    /// Save a call's result and end its task.
    pub(crate) fn finish_tool(
        &mut self,
        conversation: i64,
        place: CallPlace<'_>,
        mut outcome: ToolOutcome,
    ) -> Result<i64, DurableError> {
        let mut live = self.live(conversation)?;
        let round = self.round(&mut live, place)?;
        if outcome.interrupted.is_some() && round.is_some() {
            keep_progress(&slots(&mut live)[place.index], &mut outcome);
        }
        let id = round.as_ref().and_then(|_| slot_task(&slots(&mut live)[place.index]));
        let record = id.map(|id| self.task(id)).transpose()?.flatten();
        let started = record.as_ref().and_then(|record| id_of(record, "startedAt"));
        let mut message = json!({
            "role": "toolResult",
            "toolCallId": place.call_id,
            "toolName": outcome.name,
            "content": outcome.content,
        });
        for (key, value) in [("details", outcome.details), ("usage", outcome.usage)] {
            if let Some(value) = value {
                message[key] = value;
            }
        }
        message["isError"] = json!(outcome.is_error);
        if let Some(started) = started {
            message["durationMs"] = json!((self.now() - started).max(0));
        }
        message["timestamp"] = json!(self.now());
        if let Some(usage) = message.get("usage").cloned() {
            self.record_usage(conversation, "tools", &outcome.name, &usage)?;
        }
        let data = json!({ "diagnostics": outcome.diagnostics });
        let mut entry = EntryDraft::new(TOOL_RESULT_ENTRY_KIND, Some(data), vec![message]);
        entry.by_task = id;
        let entry = self.append_entry(conversation, entry)?;
        let Some((_, generation)) = round else { return Ok(entry) };

        if let Some(id) = id {
            let mut result = json!({ "kind": "model", "entryId": entry });
            let ending = if let Some(message) = outcome.interrupted {
                json!({ "status": "failed", "error": { "message": message }, "result": result })
            } else {
                if outcome.terminate {
                    result["control"] = json!({ "terminate": true });
                }
                json!({ "status": "completed", "result": result })
            };
            self.end_task(conversation, id, &ending)?;
        } else {
            // It never began; the round goes on without it.
            let mut state = generation.get("state").cloned().unwrap_or_default();
            remove_pending(&mut state["checkpoint"], place.call_id);
            self.set_task_state(generation, state)?;
        }
        let slot = &mut slots(&mut live)[place.index];
        slot["status"] = json!("done");
        slot["entry"] = json!(entry);
        if let Some(slot) = slot.as_object_mut() {
            for key in ["output", "droppedBytes", "droppedLines", "details", "diagnostics"] {
                slot.shift_remove(key);
            }
        }
        drop_nested_slots(&mut live, id);
        self.put_live(conversation, live)?;
        Ok(entry)
    }

    pub(crate) fn set_memo(&mut self, id: u64, name: &str, value: &Value) -> Result<(), DurableError> {
        match memo_home(self.conn(), id)? {
            MemoHome::Task(mut record) => {
                let memos = record.entry("memos").or_insert_with(|| json!({}));
                memos.as_object_mut().ok_or_else(|| unreadable("a task"))?.insert(name.to_owned(), value.clone());
                self.put_task(&record)
            }
            MemoHome::Doc(kind, scope) => {
                let key = id.to_string();
                let mut memos = self.doc(kind, scope, Some(&key))?.unwrap_or_else(|| json!({}));
                memos.as_object_mut().ok_or_else(|| unreadable(kind))?.insert(name.to_owned(), value.clone());
                self.put_doc(kind, scope, Some(&key), &memos)?;
                // The Electron app knows nothing of calls made inside this one, so it must not run it again.
                if name == TOOL_STARTED_MEMO
                    && let Scope::Task(parent) = scope
                    && let Some(mut record) = self.task(parent)?
                    && let Some(saved) = record.get_mut("state").and_then(|state| state.get_mut("checkpoint"))
                    && saved.get("replay") == Some(&json!("safe"))
                {
                    saved["replay"] = json!("unsafe");
                    saved[OWN_REPLAY] = json!("safe");
                    self.put_task(&record)?;
                }
                Ok(())
            }
        }
    }
}

/// Put what a cut-off call had shown so far in front of its result, as Pi does (`fromSlot`).
fn keep_progress(slot: &Value, outcome: &mut ToolOutcome) {
    if let Some(output) = slot.get("output").and_then(Value::as_str).filter(|output| !output.is_empty()) {
        outcome.content.insert(0, json!({ "type": "text", "text": output }));
    }
    outcome.details = outcome.details.take().or_else(|| slot.get("details").cloned());
    if let Some(shown) = slot.get("diagnostics").and_then(Value::as_array) {
        outcome.diagnostics.splice(..0, shown.iter().cloned());
    }
    let dropped = |key: &str| slot.get(key).and_then(Value::as_u64).unwrap_or(0);
    if dropped("droppedBytes") > 0 {
        let (lines, bytes) = (dropped("droppedLines"), dropped("droppedBytes"));
        let message = format!("Output truncated: {lines} lines, {bytes} bytes dropped");
        outcome.diagnostics.push(json!({ "severity": "warn", "code": "truncated", "message": message }));
    }
}

fn remove_pending(saved: &mut Value, call_id: &str) {
    if let Some(pending) = saved.get_mut("pending").and_then(Value::as_array_mut)
        && let Some(at) = pending.iter().position(|id| id == call_id)
    {
        pending.remove(at);
    }
}

/// Take the calls made under `task` out of `pi.live`, a caller before what it called.
fn drop_nested_slots(live: &mut Map<String, Value>, task: Option<i64>) {
    let Some(nested) = live.get_mut("nestedTools").and_then(Value::as_array_mut) else { return };
    let mut gone: Vec<Value> = task.into_iter().map(Value::from).collect();
    nested.retain(|slot| {
        let below = slot.get("parentTaskId").is_some_and(|parent| gone.contains(parent));
        if below && let Some(id) = slot.get("taskId") {
            gone.push(id.clone());
        }
        !below
    });
    if nested.is_empty() {
        live.shift_remove("nestedTools");
    }
}

fn open_task(conn: &Connection, id: u64) -> Result<Option<Map<String, Value>>, DurableError> {
    if id >= DETACHED_CALL {
        return Ok(None);
    }
    let found = task(conn, id.cast_signed())?;
    Ok(found.filter(|record| task_status(record) != "terminal"))
}

enum MemoHome {
    Task(Map<String, Value>),
    Doc(&'static str, Scope),
}

fn memo_home(conn: &Connection, id: u64) -> Result<MemoHome, DurableError> {
    if id & NESTED_CALL != 0 {
        let parent = (id & !NESTED_CALL) >> 20;
        if open_task(conn, parent)?.is_some() {
            return Ok(MemoHome::Doc(NESTED_MEMOS_DOC, Scope::Task(parent.cast_signed())));
        }
    } else if let Some(record) = open_task(conn, id)? {
        return Ok(MemoHome::Task(record));
    }
    Ok(MemoHome::Doc(OWN_MEMOS_DOC, Scope::Conversation(ROOT)))
}

pub(crate) fn memo(conn: &Connection, id: u64, name: &str) -> Result<Option<Value>, DurableError> {
    let memos = match memo_home(conn, id)? {
        MemoHome::Task(record) => record.get("memos").cloned(),
        MemoHome::Doc(kind, scope) => super::docs::read(conn, kind, scope, Some(&id.to_string()))?,
    };
    Ok(memos.and_then(|memos| memos.get(name).cloned()))
}

/// The entry that ends the turn when every call of its finished round asked for that.
pub(crate) fn finished_round(conn: &Connection, conversation: i64) -> Result<Option<i64>, DurableError> {
    let live = super::docs::live(conn, conversation)?;
    let Some(run) = Run::of(&live) else { return Ok(None) };
    let saved = task(conn, run.task)?.map(|generation| checkpoint(&generation)).unwrap_or_default();
    if text(&saved, "phase") == Some("tools") { round_answer(conn, &live, &saved) } else { Ok(None) }
}

/// Tasks of the calls the running turn still waits on.
pub(crate) fn waiting_calls(conn: &Connection, conversation: i64) -> Result<Vec<u64>, DurableError> {
    let live = super::docs::live(conn, conversation)?;
    let slots = live.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let open = slots.iter().filter(|slot| slot.get("status") != Some(&json!("done")));
    Ok(open.filter_map(slot_task).map(i64::unsigned_abs).collect())
}

/// The entry a finished round ends its turn with, when each of its calls asked for that.
pub(super) fn round_answer(
    conn: &Connection,
    live: &Map<String, Value>,
    saved: &Map<String, Value>,
) -> Result<Option<i64>, DurableError> {
    let slots = live.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    for slot in slots {
        let ended = slot_task(slot).map(|id| task(conn, id)).transpose()?.flatten();
        let control = ended.as_ref().and_then(|task| task.get("state")?.get("outcome")?.get("result")?.get("control"));
        if control.and_then(|control| control.get("terminate")) != Some(&json!(true)) {
            return Ok(None);
        }
    }
    Ok(if slots.is_empty() { None } else { id_of(saved, "assistant") })
}
