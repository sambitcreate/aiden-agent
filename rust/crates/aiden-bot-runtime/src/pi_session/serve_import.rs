//! The conversation an earlier Rust `aiden serve` kept in `bot-service/sessions/<bot>.json`, written
//! into the Bot's `session.sqlite` once.
//!
//! One commit holds everything and the mark that it is done, so a crash leaves either all of it or
//! none. The mark also stands beside the session: a damaged session is moved aside for an empty one,
//! which must not run the messages of that time again. The JSON file is only read. A turn it holds
//! that never ended waits for Resume, as it did there; a message sent again under the id it had is
//! still the same message.

use std::path::{Path, PathBuf};

use aiden_bots::open_work::provenance::entry_continues_turn;
use aiden_fs::{WriteAtomic, write_file_atomic};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::commit::{Commit, EntryDraft};
use super::docs::{live, read_doc_key, set_doc_key};
use super::resend::give_up_id;
use super::runs::Run;
use super::tools::{CallPlace, ToolOutcome};
use super::{ROOT, open_session, text, unreadable};
use crate::bot_input_entry::{BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND};
use crate::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableError, SubmitInput, TOOL_INTERRUPTED, TOOL_RESULT_ENTRY_KIND, map_sqlite_err,
};

/// In the session once its JSON conversation is in it.
const IMPORTED_DOC: &str = "aiden.serve-session-import";
/// Ends the name of the file beside the session that says the same.
const IMPORTED_SUFFIX: &str = ".serve-import";
/// The kind of a message saved before its sender was recorded. The outside-content guard counts it.
const UNKNOWN_INPUT_KIND: &str = "aiden.unmarked-input";
/// More than any conversation that file could still be rewritten with after each step.
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// What one import brought over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeSessionImport {
    /// Entries of the conversation, the open turn's included.
    pub entries: usize,
    /// Messages still waiting for an answer.
    pub queued: usize,
    /// Whether a turn waits for Resume.
    pub interrupted: bool,
}

fn imported_file(session_file: &Path) -> PathBuf {
    let mut name = session_file.as_os_str().to_owned();
    name.push(IMPORTED_SUFFIX);
    name.into()
}

/// Say beside the session that its import is done. When that fails, the next opening does it: until
/// then the mark in the session counts.
fn note_imported(session_file: &Path, mark: &Value) {
    let private = WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() };
    drop(write_file_atomic(&imported_file(session_file), mark.to_string().as_bytes(), private));
}

/// Bring the conversation at `json_file` into the session at `session_file`. `None` when there is no
/// such file, it was brought over before, or the session has a turn of its own to finish: old messages
/// between a tool call and its result would break that turn, so they wait for the next time the session
/// opens. The caller holds the profile, and nobody has the session open.
pub fn import_serve_session(session_file: &Path, json_file: &Path) -> Result<Option<ServeSessionImport>, DurableError> {
    let what = "the conversation aiden serve kept before";
    let found = match std::fs::symlink_metadata(json_file) {
        Ok(found) => found,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(DurableError::Storage(error.to_string())),
    };
    if !found.is_file() || found.len() > MAX_FILE_BYTES {
        return Err(unreadable(what));
    }
    if imported_file(session_file).exists() {
        return Ok(None);
    }
    let conn = open_session(session_file)?;
    if let Some(mark) = read_doc_key(&conn, ROOT, "root", IMPORTED_DOC)? {
        note_imported(session_file, &mark);
        return Ok(None);
    }
    if has_open_turn(&conn)? {
        return Ok(None);
    }
    let raw = std::fs::read(json_file).map_err(|error| DurableError::Storage(error.to_string()))?;
    let saved: Map<String, Value> = serde_json::from_slice(&raw).map_err(|_| unreadable(what))?;
    if !matches!(saved.get("version").and_then(Value::as_i64), None | Some(1)) {
        return Err(DurableError::ForeignSession);
    }
    let mut import = Import { commit: Commit::begin(&conn)?, saved: &saved, done: ServeSessionImport::default() };
    import.history()?;
    import.open_turn()?;
    import.waiting()?;
    let Import { mut commit, done, .. } = import;
    let mark = json!({ "version": 1, "imported": done });
    set_doc_key(&mut commit, ROOT, "root", IMPORTED_DOC, &mark)?;
    commit.finish()?;
    note_imported(session_file, &mark);
    Ok(Some(done))
}

struct Import<'a> {
    commit: Commit<'a>,
    saved: &'a Map<String, Value>,
    done: ServeSessionImport,
}

/// How a message ended there.
enum Ended<'a> {
    Answered,
    /// The provider or the app failed it.
    Failed {
        error: &'a str,
        model_error: bool,
    },
    /// Stopped by the person, or cut off by something that cannot go on here.
    Stopped,
}

impl<'a> Import<'a> {
    fn list(&self, key: &str) -> &'a [Value] {
        self.saved.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
    }

    /// Everything that ended.
    fn history(&mut self) -> Result<(), DurableError> {
        let mut rest = self.list("entries");
        while let Some((first, after)) = rest.split_first() {
            if !is_input(first) {
                self.append(first)?;
                rest = after;
                continue;
            }
            let steps = after.iter().take_while(|entry| !is_input(entry)).count();
            let (turn, later) = after.split_at(steps);
            let entry = self.append(first)?;
            let answer = self.steps(turn)?;
            let submission = first.get("submissionId").or_else(|| first.get("requestId")).and_then(Value::as_str);
            if let Some(id) = submission {
                let ended = match self.ending(id) {
                    // Its ending was kept for a while only, the failed reply for good.
                    Ended::Answered => {
                        turn.iter().rfind(|entry| has_role(entry)).and_then(failure_of).unwrap_or(Ended::Answered)
                    }
                    ended => ended,
                };
                let request_id = first.get("requestId").and_then(Value::as_str);
                self.ended_input(first, request_id, entry, answer, &ended)?;
            }
            rest = later;
        }
        // Fires and messages that were finished without a trace of them in the conversation.
        for id in self.list("completedRequestIds").iter().filter_map(Value::as_str) {
            if !self.is_known(id)? {
                self.record(Some(id), "done", Map::new())?;
            }
        }
        for ending in self.list("endings") {
            let Some(id) = ending.get("submissionId").and_then(Value::as_str) else { continue };
            // Only a routine's fire counts after it failed with nothing done: a message may be sent again.
            if (id.starts_with("routine:") || ending.get("error").is_none()) && !self.is_known(id)? {
                let ended = self.ending(id);
                self.unanswered(Some(id), None, &ended, false)?;
            }
        }
        Ok(())
    }

    fn ending(&self, submission_id: &str) -> Ended<'a> {
        let endings = self.list("endings").iter().rev();
        let mut mine = endings.filter(|ending| text_of(ending, "submissionId") == Some(submission_id));
        match mine.next() {
            None => Ended::Answered,
            Some(ending) => match text_of(ending, "error") {
                Some(error) => {
                    Ended::Failed { error, model_error: ending.get("modelError") == Some(&Value::Bool(true)) }
                }
                None => Ended::Stopped,
            },
        }
    }

    /// Record how a message of the conversation ended, under the id it can be asked about.
    fn ended_input(
        &mut self,
        input: &Value,
        request_id: Option<&str>,
        entry: i64,
        answer: Option<i64>,
        ended: &Ended<'_>,
    ) -> Result<(), DurableError> {
        let mut known = request_id;
        if let Some(id) = request_id
            && self.is_known(id)?
        {
            known = None;
        }
        match ended {
            Ended::Answered => {
                let mut record = Map::new();
                record.insert("entry".to_owned(), json!(entry));
                if let Some(answer) = answer {
                    record.insert("answer".to_owned(), json!(answer));
                }
                self.record(known, "done", record)
            }
            // A failed message may be sent again under its id, except a routine's fire, which runs once.
            Ended::Failed { .. } if input["kind"] != BOT_ROUTINE_INPUT_KIND => {
                self.unanswered(known, Some(entry), ended, true)
            }
            _ => self.unanswered(known, Some(entry), ended, false),
        }
    }

    fn unanswered(
        &mut self,
        request_id: Option<&str>,
        entry: Option<i64>,
        ended: &Ended<'_>,
        again: bool,
    ) -> Result<(), DurableError> {
        let (reason, detail) = match ended {
            Ended::Failed { error, model_error: true } => ("model_error", Some(*error)),
            Ended::Failed { error, .. } => ("error", Some(*error)),
            _ => ("aborted", None),
        };
        let mut record = Map::new();
        record.insert("reason".to_owned(), json!(reason));
        if let Some(detail) = detail {
            record.insert("detail".to_owned(), json!(detail));
        }
        if let Some(entry) = entry {
            record.insert("entry".to_owned(), json!(entry));
        }
        if let Some(id) = request_id.filter(|_| again) {
            record.insert("requestId".to_owned(), json!(id));
            give_up_id(&mut record);
        }
        self.record(request_id.filter(|_| !again), "unanswered", record)
    }

    fn record(
        &mut self,
        request_id: Option<&str>,
        status: &str,
        mut record: Map<String, Value>,
    ) -> Result<(), DurableError> {
        if let Some(id) = request_id {
            record.insert("requestId".to_owned(), json!(id));
        }
        record.insert("type".to_owned(), json!("input"));
        record.insert("status".to_owned(), json!(status));
        self.commit.insert_submission(ROOT, None, record).map(drop)
    }

    fn is_known(&self, request_id: &str) -> Result<bool, DurableError> {
        is_known(self.commit.conn(), request_id)
    }

    /// Append what a turn wrote. Returns the entry that answered it.
    fn steps(&mut self, written: &[Value]) -> Result<Option<i64>, DurableError> {
        let mut answer = None;
        for (index, entry) in written.iter().enumerate() {
            let id = self.append(entry)?;
            match text_of(entry, "role") {
                Some("assistant") => {
                    // A model takes no call without a result, and one that was cut off may have worked.
                    let unanswered: Vec<_> = calls_of(entry)
                        .into_iter()
                        .filter(|(call, _)| !written[index..].iter().any(|later| answers(later, call)))
                        .collect();
                    answer = (calls_of(entry).is_empty() && failure_of(entry).is_none()).then_some(id);
                    for (call, name) in unanswered {
                        self.append(&json!({
                            "role": "toolResult", "toolCallId": call, "toolName": name,
                            "content": TOOL_INTERRUPTED, "isError": true, "createdAt": entry["createdAt"],
                        }))?;
                    }
                }
                Some("tool" | "toolResult") => answer = None,
                _ => {}
            }
        }
        Ok(answer)
    }

    fn append(&mut self, entry: &Value) -> Result<i64, DurableError> {
        let (kind, data, model) = pi_entry(entry);
        self.done.entries += 1;
        self.commit.append_entry(ROOT, EntryDraft::new(&kind, data, model))
    }

    /// The turn that was cut off, waiting for Resume with what it had done.
    fn open_turn(&mut self) -> Result<(), DurableError> {
        let waits =
            text(self.saved, "interruptedSubmission").filter(|_| text(self.saved, "status") == Some("interrupted"));
        let Some(id) = text(self.saved, "runningSubmission").or(waits) else { return Ok(()) };
        let fallback = json!({
            "submissionId": id,
            "requestId": (!id.starts_with("sub_")).then_some(id),
            "text": "Continue from where you were interrupted.",
            "kind": UNKNOWN_INPUT_KIND,
        });
        let input = self.saved.get("runningInput").filter(|input| input.is_object()).unwrap_or(&fallback);
        let written = self.list("runningEntries");
        let place = json!({
            "role": "user", "kind": input["kind"], "content": input["text"], "createdAt": input["createdAt"],
            "requestId": input["requestId"], "attachments": input["attachments"], "data": input["data"],
        });
        let request_id = text_of(input, "requestId");
        let known = request_id.map(|id| self.is_known(id)).transpose()?.unwrap_or(false);
        // The shared conversation knows this message: the turn stays as far as it came here.
        if known {
            let entry = self.append(&place)?;
            self.steps(written)?;
            return self.ended_input(&place, request_id, entry, None, &Ended::Stopped);
        }
        let (kind, data, mut model) = pi_entry(&place);
        let message = model.pop().unwrap_or_default();
        let submit = SubmitInput {
            request_id: request_id.map(ToOwned::to_owned),
            ..SubmitInput::input("").with_entry(kind, data)
        };
        self.commit.start_saved_input(ROOT, &submit, message)?;
        self.done.entries += 1;
        self.done.interrupted = true;
        for (index, entry) in written.iter().enumerate() {
            if text_of(entry, "role") != Some("assistant") {
                if !is_tool_result(entry) {
                    self.append(entry)?;
                }
                continue;
            }
            let calls = calls_of(entry);
            self.commit.begin_request(ROOT, None)?;
            let message = pi_entry(entry).2.pop().unwrap_or_default();
            // Cut off between its answer and its end: Resume only ends it.
            let answered = !cut_short(entry) && !written[index + 1..].iter().any(has_role);
            let assistant = self.commit.save_answer(ROOT, message, &calls, answered)?;
            self.done.entries += 1;
            for (at, (call, name)) in calls.iter().enumerate() {
                let place = CallPlace { assistant, index: at, call_id: call };
                self.commit.open_call(ROOT, place, None)?;
                let result = written[index..].iter().find(|later| answers(later, call));
                let said = result.map_or(TOOL_INTERRUPTED, |result| text_of(result, "content").unwrap_or_default());
                let outcome = ToolOutcome {
                    name: name.clone(),
                    is_error: result.is_none_or(|result| result["isError"] == true),
                    content: vec![json!({ "type": "text", "text": said })],
                    details: None,
                    usage: None,
                    diagnostics: Vec::new(),
                    terminate: false,
                    interrupted: result.is_none().then(|| TOOL_INTERRUPTED.to_owned()),
                };
                self.commit.finish_tool(ROOT, place, outcome)?;
                self.done.entries += 1;
            }
        }
        Ok(())
    }

    /// Messages nobody had answered yet.
    fn waiting(&mut self) -> Result<(), DurableError> {
        for input in self.list("queued") {
            let request_id = text_of(input, "requestId");
            if request_id.map(|id| self.is_known(id)).transpose()?.unwrap_or(false) {
                continue;
            }
            let (kind, data, mut model) = pi_entry(&json!({
                "role": "user", "kind": input["kind"], "content": input["text"], "requestId": input["requestId"],
                "attachments": input["attachments"], "data": input["data"],
            }));
            let mut submit = SubmitInput::input("").with_entry(kind, data);
            submit.content = model.pop().map(|mut message| message["content"].take()).unwrap_or_default();
            submit.request_id = request_id.map(ToOwned::to_owned);
            self.commit.queue_input(ROOT, &submit)?;
            self.done.queued += 1;
        }
        Ok(())
    }
}

fn has_open_turn(conn: &Connection) -> Result<bool, DurableError> {
    let placed = "SELECT EXISTS (SELECT 1 FROM submissions WHERE conversation_id = ?1 AND status = 'placed')";
    let placed: bool = conn.query_row(placed, params![ROOT], |row| row.get(0)).map_err(map_sqlite_err)?;
    Ok(placed || Run::of(&live(conn, ROOT)?).is_some())
}

fn is_known(conn: &Connection, request_id: &str) -> Result<bool, DurableError> {
    conn.query_row(
        "SELECT 1 FROM submissions WHERE conversation_id = ?1 AND request_id = ?2 LIMIT 1",
        params![ROOT, request_id],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
    .map_err(map_sqlite_err)
}

/// Whether an assistant entry is what was left of an answer, not one.
fn cut_short(entry: &Value) -> bool {
    matches!(text_of(entry, "stopReason"), Some("error" | "aborted"))
}

/// Why the turn failed whose last entry this is.
fn failure_of(entry: &Value) -> Option<Ended<'_>> {
    let error = text_of(entry, "errorMessage").unwrap_or("The reply failed.");
    (text_of(entry, "stopReason") == Some("error")).then_some(Ended::Failed { error, model_error: false })
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Whether this message starts a turn. What a Stop hook asked for goes on with the turn before it.
fn is_input(entry: &Value) -> bool {
    let said = text_of(entry, "content").unwrap_or_default();
    text_of(entry, "role") == Some("user")
        && !entry_continues_turn(text_of(entry, "kind").unwrap_or_default(), entry.get("data"), said)
}

/// Whether the model reads this entry; a card or notice it does not.
fn has_role(entry: &Value) -> bool {
    text_of(entry, "role").is_some()
}

fn is_tool_result(entry: &Value) -> bool {
    matches!(text_of(entry, "role"), Some("tool" | "toolResult"))
}

fn call_id(result: &Value) -> Option<&str> {
    text_of(result, "toolCallId").or_else(|| text_of(result, "tool_call_id"))
}

fn answers(entry: &Value, call: &str) -> bool {
    is_tool_result(entry) && call_id(entry) == Some(call)
}

/// Id and name of every tool an assistant entry asked for.
fn calls_of(entry: &Value) -> Vec<(String, String)> {
    let message = assistant_content(entry);
    let calls = message.iter().filter(|block| block["type"] == "toolCall");
    calls.filter_map(|call| Some((text_of(call, "id")?.to_owned(), text_of(call, "name")?.to_owned()))).collect()
}

/// Kind, data and messages of one entry as Pi keeps it.
fn pi_entry(entry: &Value) -> (String, Option<Value>, Vec<Value>) {
    let data = entry.get("data").filter(|data| !data.is_null()).cloned();
    let kind = text_of(entry, "kind").map(ToOwned::to_owned);
    let mut message = match text_of(entry, "role") {
        Some("user") => {
            let mut data = data.unwrap_or_else(|| json!({}));
            if let (Some(fields), Some(id)) = (data.as_object_mut(), text_of(entry, "requestId")) {
                fields.entry("requestId").or_insert_with(|| json!(id));
            }
            let kind = kind.unwrap_or_else(|| UNKNOWN_INPUT_KIND.to_owned());
            let empty = data.as_object().is_some_and(Map::is_empty) && kind != BOT_PERSON_INPUT_KIND;
            let mut message = json!({ "role": "user", "content": user_content(entry) });
            stamp(&mut message, entry);
            return (kind, (!empty).then_some(data), vec![message]);
        }
        Some("assistant") => {
            let content = assistant_content(entry);
            let asks = content.iter().any(|block| block["type"] == "toolCall");
            let stop = match text_of(entry, "stopReason") {
                Some(stop) if cut_short(entry) => stop,
                _ if asks => "toolUse",
                _ => "stop",
            };
            let mut message = json!({ "role": "assistant", "content": content, "stopReason": stop });
            if let Some(error) = text_of(entry, "errorMessage") {
                message["errorMessage"] = json!(error);
            }
            message
        }
        Some("tool" | "toolResult") => json!({
            "role": "toolResult",
            "toolCallId": call_id(entry).unwrap_or_default(),
            "toolName": text_of(entry, "toolName").unwrap_or("tool"),
            "content": [{ "type": "text", "text": text_of(entry, "content").unwrap_or_default() }],
            "isError": entry["isError"] == true,
        }),
        _ => return (kind.unwrap_or_else(|| "aiden.unknown".to_owned()), data, Vec::new()),
    };
    stamp(&mut message, entry);
    let assistant = message["role"] == "assistant";
    let own = if assistant { ASSISTANT_ENTRY_KIND } else { TOOL_RESULT_ENTRY_KIND };
    (own.to_owned(), data, vec![message])
}

fn stamp(message: &mut Value, entry: &Value) {
    let at = entry.get("createdAt").and_then(Value::as_f64).unwrap_or_default();
    message["timestamp"] = if at.fract() == 0.0 { json!(at as i64) } else { json!(at) };
}

fn user_content(entry: &Value) -> Value {
    let said = text_of(entry, "content").unwrap_or_default();
    let files = entry.get("attachments").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let images = files.iter().filter(|file| file["type"] == "image").filter_map(|file| {
        let data = text_of(file, "data")?;
        Some(json!({ "type": "image", "data": data, "mimeType": text_of(file, "mimeType").unwrap_or("image/png") }))
    });
    let images: Vec<Value> = images.collect();
    if images.is_empty() {
        return json!(said);
    }
    Value::Array(std::iter::once(json!({ "type": "text", "text": said })).chain(images).collect())
}

fn assistant_content(entry: &Value) -> Vec<Value> {
    let list = |key: &str| entry.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let blocks = list("contentBlocks");
    if !blocks.is_empty() && blocks.iter().all(|block| text_of(block, "type").is_some()) {
        return blocks.to_vec();
    }
    let mut content = Vec::new();
    for thought in list("thinkingBlocks") {
        let mut block = json!({ "type": "thinking", "thinking": text_of(thought, "thinking").unwrap_or_default() });
        if let Some(signature) =
            text_of(thought, "thinkingSignature").or_else(|| text_of(thought, "thinking_signature"))
        {
            block["thinkingSignature"] = json!(signature);
        }
        if let Some(redacted) = thought.get("redacted").and_then(Value::as_bool) {
            block["redacted"] = json!(redacted);
        }
        content.push(block);
    }
    if let Some(said) = text_of(entry, "content").filter(|said| !said.is_empty()) {
        content.push(json!({ "type": "text", "text": said }));
    }
    for call in list("toolCalls") {
        let (Some(id), Some(name)) = (text_of(call, "id"), text_of(call, "name")) else { continue };
        let arguments = call.get("arguments").filter(|arguments| arguments.is_object()).cloned();
        let mut block = json!({
            "type": "toolCall", "id": id, "name": name, "arguments": arguments.unwrap_or_else(|| json!({})),
        });
        for (key, old) in [("thoughtSignature", "thought_signature"), ("namespace", "namespace")] {
            if let Some(value) = text_of(call, key).or_else(|| text_of(call, old)) {
                block[key] = json!(value);
            }
        }
        content.push(block);
    }
    content
}
