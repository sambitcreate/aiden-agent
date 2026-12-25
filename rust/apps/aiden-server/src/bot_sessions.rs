//! Each durable Bot's conversation on `aiden serve`: one JSON file with its entries, the turn it
//! runs, and the messages waiting for that turn to end (`main/services/bot-runtime/bot-session-service.ts`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_bot_runtime::bot_input_entry::{BOT_MESSAGE_INPUT_KIND, BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND};
use aiden_bot_runtime::durable_harness::{ANSWER_HOOK_INPUT_KEY, EntryRecord, TOOL_INTERRUPTED, USER_ENTRY_KIND};
use aiden_bots::ingress::bot_turn_attended;
use aiden_bots::pause_store::BotPauseStore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::Notify;
use tokio::sync::broadcast;

use crate::active_bot_turns::ActiveBotTurns;
use crate::serve_lifetime::{atomic_json, read_json};

/// How many ends of messages that left no reply are kept for whoever still asks.
const KEPT_ENDINGS: usize = 64;
/// The kind of a message saved before its sender was recorded. The outside-content guard counts it.
const UNKNOWN_INPUT_KIND: &str = "aiden.unmarked-input";
/// `BOT_NOTICE_ENTRY_KIND`
pub(crate) const NOTICE_KIND: &str = aiden_bot_runtime::bot_session_service::BOT_NOTICE_ENTRY_KIND;

pub(crate) fn fresh_id(prefix: &str) -> String {
    format!("{prefix}_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// One message for a Bot, from when it is accepted until its turn ends.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotInput {
    pub(crate) submission_id: String,
    /// The id of its entry in the conversation.
    pub(crate) entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) request_id: Option<String>,
    pub(crate) text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attachments: Vec<Value>,
    /// Who sent it (`bot-input-entry.ts`).
    pub(crate) kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) data: Option<Value>,
    /// How many Bot messages led here.
    #[serde(default)]
    pub(crate) chain_depth: u32,
    pub(crate) created_at: i64,
}

impl BotInput {
    pub(crate) fn new(text: &str, request_id: Option<&str>, created_at: i64) -> Self {
        let kind = match request_id {
            Some(id) if id.starts_with("botreply:") => BOT_MESSAGE_INPUT_KIND,
            Some(id) if !bot_turn_attended(&[Some(id)]) => BOT_ROUTINE_INPUT_KIND,
            _ => BOT_PERSON_INPUT_KIND,
        };
        Self {
            submission_id: request_id.map_or_else(|| fresh_id("sub"), ToOwned::to_owned),
            entry_id: fresh_id("msg"),
            request_id: request_id.map(ToOwned::to_owned),
            text: text.to_owned(),
            attachments: Vec::new(),
            kind: kind.to_owned(),
            data: None,
            chain_depth: 0,
            created_at,
        }
    }

    pub(crate) fn by_person(&self) -> bool {
        self.kind == BOT_PERSON_INPUT_KIND
    }

    /// Its entry in the conversation.
    pub(crate) fn entry(&self) -> Value {
        let mut entry = json!({
            "id": self.entry_id,
            "role": "user",
            "kind": self.kind,
            "submissionId": self.submission_id,
            "content": self.text,
            "createdAt": self.created_at,
        });
        if let Some(request_id) = &self.request_id {
            entry["requestId"] = json!(request_id);
        }
        if !self.attachments.is_empty() {
            entry["attachments"] = json!(self.attachments);
        }
        if let Some(data) = &self.data {
            entry["data"] = data.clone();
        }
        entry
    }
}

/// An entry the model never reads: a card or a notice.
pub(crate) fn display_entry(kind: &str, data: Value, created_at: i64) -> Value {
    json!({ "id": fresh_id("msg"), "kind": kind, "data": data, "createdAt": created_at })
}

/// What a Stop hook asked for after an answer, saved as a message of the same turn.
pub(crate) fn hook_entry(text: &str, created_at: i64) -> Value {
    let id = fresh_id("msg");
    let data = json!({ (ANSWER_HOOK_INPUT_KEY): true });
    json!({ "id": id, "role": "user", "kind": USER_ENTRY_KIND, "content": text, "data": data, "createdAt": created_at })
}

pub(crate) fn by_hook(entry: &Value) -> bool {
    entry["data"].get(ANSWER_HOOK_INPUT_KEY).is_some()
}

/// The reply of a turn that failed. The model never reads it.
fn failed_reply(partial_text: &str, error: &str, created_at: i64) -> Value {
    json!({
        "id": fresh_id("msg"),
        "role": "assistant",
        "content": partial_text,
        "stopReason": "error",
        "errorMessage": error,
        "createdAt": created_at,
    })
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TurnEnd {
    Completed,
    /// Stopped part-way; it waits for Resume.
    Interrupted,
    Failed {
        error: String,
        /// The provider refused or broke off, not Aiden.
        model_error: bool,
        /// What the model wrote before it broke off.
        partial_text: String,
    },
}

/// Where a message stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Submission {
    /// It runs or waits its turn. `held` while nothing moves until the person acts.
    Pending {
        held: bool,
    },
    Completed {
        reply: String,
    },
    Failed {
        error: String,
        model_error: bool,
    },
    /// Its turn was cut short and waits for Resume.
    Interrupted,
    /// Its turn was dismissed, or it was taken out of the queue.
    Dismissed,
    /// Nothing here knows it.
    Unknown,
}

/// One Bot's saved conversation.
pub(crate) struct Session {
    doc: Map<String, Value>,
    changed: bool,
}

impl Session {
    fn str(&self, key: &str) -> Option<&str> {
        self.doc.get(key).and_then(Value::as_str)
    }

    fn list(&self, key: &str) -> &[Value] {
        self.doc.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
    }

    fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.doc.insert(key.to_owned(), value.into());
        self.changed = true;
    }

    fn unset(&mut self, key: &str) {
        self.changed |= self.doc.remove(key).is_some();
    }

    fn append(&mut self, key: &str, more: impl IntoIterator<Item = Value>) {
        let mut list = self.list(key).to_vec();
        list.extend(more);
        self.set(key, list);
    }

    pub(crate) fn status(&self) -> &str {
        self.str("status").unwrap_or("idle")
    }

    pub(crate) fn running(&self) -> Option<&str> {
        self.str("runningSubmission")
    }

    pub(crate) fn interrupted(&self) -> Option<&str> {
        self.str("interruptedSubmission").filter(|_| self.status() == "interrupted")
    }

    pub(crate) fn entries(&self) -> &[Value] {
        self.list("entries")
    }

    fn queued(&self) -> Vec<BotInput> {
        self.list("queued").iter().filter_map(|input| serde_json::from_value(input.clone()).ok()).collect()
    }

    /// Whether the Bot has any work left.
    pub(crate) fn busy(&self) -> bool {
        self.running().is_some() || self.interrupted().is_some() || !self.list("queued").is_empty()
    }

    fn completed(&self, request_id: &str) -> bool {
        self.list("completedRequestIds").iter().any(|id| id.as_str() == Some(request_id))
    }

    fn ending(&self, submission_id: &str) -> Option<&Value> {
        self.list("endings").iter().rev().find(|ending| ending["submissionId"].as_str() == Some(submission_id))
    }

    /// Whether `request_id` was accepted before. A failed message may be sent again, except a
    /// routine's fire, which runs once.
    pub(crate) fn knows(&self, request_id: &str, fire: bool) -> bool {
        match self.submission(request_id, false) {
            Submission::Unknown => false,
            Submission::Failed { .. } | Submission::Dismissed => fire,
            _ => true,
        }
    }

    pub(crate) fn submission(&self, submission_id: &str, paused: bool) -> Submission {
        if self.interrupted() == Some(submission_id) {
            return Submission::Interrupted;
        }
        if self.running() == Some(submission_id) {
            return Submission::Pending { held: false };
        }
        if self.is_queued(submission_id) {
            return Submission::Pending { held: paused || self.interrupted().is_some() };
        }
        if let Some(ending) = self.ending(submission_id) {
            return match ending["error"].as_str() {
                Some(error) => Submission::Failed {
                    error: error.to_owned(),
                    model_error: ending["modelError"].as_bool() == Some(true),
                },
                None => Submission::Dismissed,
            };
        }
        let entries = self.entries();
        let sent = entries.iter().rposition(|entry| entry["submissionId"].as_str() == Some(submission_id));
        match sent {
            // Its ending is only kept for a while, but the conversation says how the turn went, though
            // not whether the provider was at fault.
            Some(at) => match failure_of(&entries[at + 1..]) {
                Some(error) => Submission::Failed { error, model_error: false },
                None => Submission::Completed { reply: reply_of(&entries[at + 1..]) },
            },
            None if self.completed(submission_id) => Submission::Completed { reply: String::new() },
            None => Submission::Unknown,
        }
    }

    pub(crate) fn queue(&mut self, input: &BotInput) -> Result<(), String> {
        // Sent again after it failed: what it came to then no longer counts.
        let endings = self.list("endings");
        if endings.iter().any(|ending| ending["submissionId"].as_str() == Some(&input.submission_id)) {
            let left: Vec<Value> = endings
                .iter()
                .filter(|ending| ending["submissionId"].as_str() != Some(&input.submission_id))
                .cloned()
                .collect();
            self.set("endings", left);
        }
        self.forget_failed(&input.submission_id);
        self.append("queued", [serde_json::to_value(input).map_err(|e| e.to_string())?]);
        Ok(())
    }

    /// Takes a message whose turn only failed out of the conversation, with what it answered before a Stop
    /// hook made it go on; it comes back as it is sent again. A turn that used tools stays.
    fn forget_failed(&mut self, submission_id: &str) {
        let entries = self.entries();
        let sent = entries.iter().rposition(|entry| entry["submissionId"].as_str() == Some(submission_id));
        let Some(at) = sent else { return };
        let turn = entries[at + 1..].iter().take_while(|entry| entry["role"] != "user" || by_hook(entry));
        let only_said =
            |entry: &&Value| by_hook(entry) || (entry["role"] == "assistant" && entry["toolCalls"].is_null());
        let said = turn.take_while(|entry| entry["stopReason"] != "error" && only_said(entry)).count();
        let failed = at + 1 + said;
        if entries.get(failed).is_none_or(|reply| reply["stopReason"] != "error") {
            return;
        }
        let mut left = entries.to_vec();
        left.drain(at..=failed);
        self.set("entries", left);
    }

    pub(crate) fn is_queued(&self, submission_id: &str) -> bool {
        self.list("queued").iter().any(|input| input["submissionId"].as_str() == Some(submission_id))
    }

    /// The next message to answer. None while a turn runs or waits for Resume.
    pub(crate) fn next(&self) -> Option<BotInput> {
        if self.running().is_some() || self.interrupted().is_some() {
            return None;
        }
        self.queued().into_iter().next()
    }

    fn unqueue(&mut self, submission_id: &str) -> bool {
        let left: Vec<Value> = self
            .list("queued")
            .iter()
            .filter(|input| input["submissionId"].as_str() != Some(submission_id))
            .cloned()
            .collect();
        let found = left.len() < self.list("queued").len();
        if left.is_empty() {
            self.unset("queued");
        } else if found {
            self.set("queued", left);
        }
        found
    }

    /// Starts the turn that answers `input`.
    pub(crate) fn start(&mut self, input: &BotInput, now: i64) -> Result<(), String> {
        self.unqueue(&input.submission_id);
        if let Some(label) = input.data.as_ref().and_then(|data| data["label"].as_str()) {
            let notice = json!({ "notice": "routine", "label": label, "requestId": input.request_id });
            self.append("entries", [display_entry(NOTICE_KIND, notice, now)]);
        }
        self.set("status", "running");
        self.set("interruptedSubmission", Value::Null);
        self.set("runningSubmission", input.submission_id.clone());
        self.set("runningInput", serde_json::to_value(input).map_err(|e| e.to_string())?);
        self.set("runningEntries", Vec::<Value>::new());
        Ok(())
    }

    /// Runs the interrupted turn again from where it stopped, as the same input
    /// (bot-session-service.ts:1579). Tool calls that finished never run again.
    pub(crate) fn resume(&mut self, now: i64) -> Option<BotInput> {
        let submission_id = self.interrupted()?.to_owned();
        let input = self.running_input(&submission_id, now);
        let done = answered_steps(self.list("runningEntries"), now);
        self.set("status", "running");
        self.set("interruptedSubmission", Value::Null);
        self.set("runningSubmission", submission_id);
        self.set("runningEntries", done);
        self.set("runningInput", serde_json::to_value(&input).ok()?);
        Some(input)
    }

    fn running_input(&self, submission_id: &str, now: i64) -> BotInput {
        self.doc.get("runningInput").and_then(|input| serde_json::from_value(input.clone()).ok()).unwrap_or_else(|| {
            let request_id = Some(submission_id).filter(|id| !id.starts_with("sub_"));
            let input = BotInput::new("Continue from where you were interrupted.", request_id, now);
            BotInput { submission_id: submission_id.to_owned(), ..input }
        })
    }

    /// The input being answered, and what its turn wrote so far.
    pub(crate) fn live(&self) -> Option<(BotInput, &[Value])> {
        let submission_id = self.running().or(self.interrupted())?;
        Some((self.running_input(submission_id, 0), self.list("runningEntries")))
    }

    /// Adds what the turn of `submission_id` wrote. A turn that no longer runs writes nothing.
    pub(crate) fn write(&mut self, submission_id: &str, entry: Value) -> bool {
        let running = self.running() == Some(submission_id);
        if running {
            self.append("runningEntries", [entry]);
        }
        running
    }

    /// Adds the answer of the turn of `submission_id`, with what a Stop hook asked for next. A message
    /// that waits is answered instead. Whether the turn goes on; `None` when it no longer runs.
    pub(crate) fn write_answer(&mut self, submission_id: &str, answer: Value, next: Option<Value>) -> Option<bool> {
        let next = next.filter(|_| self.list("queued").is_empty());
        let goes_on = next.is_some();
        let running = self.running() == Some(submission_id);
        if running {
            self.append("runningEntries", std::iter::once(answer).chain(next));
        }
        running.then_some(goes_on)
    }

    /// Adds a card or notice to the conversation, after the turn's own entries while one runs.
    pub(crate) fn add_display(&mut self, entry: Value) {
        let key = if self.live().is_some() { "runningEntries" } else { "entries" };
        self.append(key, [entry]);
    }

    /// Shows what the running turn waits for, if anything.
    pub(crate) fn wait_for_approval(&mut self, pending: Option<Value>) {
        if self.running().is_none() {
            return;
        }
        match pending {
            Some(pending) => {
                self.set("status", "waiting_approval");
                self.set("pendingApproval", pending);
            }
            None => {
                self.set("status", "running");
                self.unset("pendingApproval");
            }
        }
    }

    /// Cuts the running turn short. It waits for Resume with everything it wrote.
    pub(crate) fn interrupt(&mut self) -> Option<String> {
        let submission_id = self.running()?.to_owned();
        self.set("status", "interrupted");
        self.set("interruptedSubmission", submission_id.clone());
        self.set("runningSubmission", Value::Null);
        self.unset("pendingApproval");
        Some(submission_id)
    }

    /// Ends the turn of `submission_id`, unless something else ended it first.
    pub(crate) fn end(&mut self, submission_id: &str, end: &TurnEnd, resumed_by: Option<&str>, now: i64) -> bool {
        if self.running() != Some(submission_id) {
            return false;
        }
        match end {
            TurnEnd::Interrupted => {
                let _ = self.interrupt();
            }
            TurnEnd::Completed => {
                let input = self.running_input(submission_id, now);
                self.settle(&input, None, now);
                let mut done = self.list("completedRequestIds").to_vec();
                for id in input.request_id.as_deref().into_iter().chain(resumed_by) {
                    if !done.iter().any(|known| known.as_str() == Some(id)) {
                        done.push(json!(id));
                    }
                }
                self.set("completedRequestIds", done);
            }
            TurnEnd::Failed { error, model_error, partial_text } => {
                let input = self.running_input(submission_id, now);
                let mut done = answered_steps(self.list("runningEntries"), now);
                done.push(failed_reply(partial_text, error, now));
                self.set("runningEntries", done);
                self.settle(&input, Some(json!({ "error": error, "modelError": model_error })), now);
            }
        }
        true
    }

    /// Ends the turn that runs or waits for Resume without an answer. What it did stays in the
    /// conversation.
    pub(crate) fn dismiss(&mut self, now: i64) -> Option<String> {
        let submission_id = self.running().or(self.interrupted())?.to_owned();
        let input = self.running_input(&submission_id, now);
        self.settle(&input, Some(json!({})), now);
        Some(submission_id)
    }

    /// Takes a message that has not started out of the queue.
    pub(crate) fn withdraw(&mut self, submission_id: &str) -> bool {
        let found = self.unqueue(submission_id);
        if found {
            self.keep_ending(submission_id, json!({}));
        }
        found
    }

    fn keep_ending(&mut self, submission_id: &str, mut ending: Value) {
        ending["submissionId"] = json!(submission_id);
        let mut endings = self.list("endings").to_vec();
        endings.push(ending);
        let old = endings.len().saturating_sub(KEPT_ENDINGS);
        self.set("endings", endings.split_off(old));
    }

    /// Moves the turn into the conversation with everything it did, a failed answer included.
    fn settle(&mut self, input: &BotInput, ending: Option<Value>, now: i64) {
        let written = answered_steps(self.list("runningEntries"), now);
        self.append("entries", std::iter::once(input.entry()).chain(written));
        if let Some(ending) = ending {
            self.keep_ending(&input.submission_id, ending);
        }
        self.set("status", "idle");
        self.set("interruptedSubmission", Value::Null);
        self.set("runningSubmission", Value::Null);
        for key in ["runningInput", "runningEntries", "runningText", "pendingApproval"] {
            self.unset(key);
        }
    }

    /// Every entry, the running turn's included, oldest first.
    pub(crate) fn all_entries(&self) -> Vec<Value> {
        let mut entries = self.entries().to_vec();
        if let Some((input, written)) = self.live() {
            entries.push(input.entry());
            entries.extend(written.iter().cloned());
        }
        entries
    }

    /// The conversation as the Bot tools read it, newest first.
    pub(crate) fn records(&self, bot_id: &str) -> Vec<EntryRecord> {
        let entries = self.all_entries();
        let mut records: Vec<EntryRecord> =
            entries.iter().zip(1_u64..).map(|(entry, id)| record_of(entry, id, bot_id)).collect();
        records.reverse();
        records
    }
}

fn record_of(entry: &Value, id: u64, bot_id: &str) -> EntryRecord {
    let role = entry["role"].as_str();
    let kind = match (entry["kind"].as_str(), role) {
        (Some(kind), _) => kind,
        (None, Some("assistant")) => "pi.assistant",
        (None, Some("toolResult" | "tool")) => "pi.tool-result",
        _ => UNKNOWN_INPUT_KIND,
    };
    let model = match role {
        Some("tool" | "toolResult") => vec![json!({
            "role": "toolResult",
            "toolCallId": entry["toolCallId"],
            "toolName": entry["toolName"].as_str().unwrap_or("tool"),
            "content": [{ "type": "text", "text": entry["content"].as_str().unwrap_or_default() }],
            "isError": entry["isError"].as_bool() == Some(true),
            "timestamp": entry["createdAt"],
        })],
        Some("assistant") => {
            let text = json!([{ "type": "text", "text": entry["content"].as_str().unwrap_or_default() }]);
            let content = entry.get("contentBlocks").cloned().unwrap_or(text);
            vec![json!({ "role": "assistant", "content": content, "timestamp": entry["createdAt"] })]
        }
        Some(role) => vec![json!({ "role": role, "content": entry["content"], "timestamp": entry["createdAt"] })],
        None => Vec::new(),
    };
    EntryRecord {
        id,
        conversation_id: bot_id.to_owned(),
        kind: kind.to_owned(),
        head: None,
        data: entry.get("data").cloned(),
        model,
        created_at: entry["createdAt"].as_i64().unwrap_or_default(),
    }
}

/// The error a turn ended with, from what it wrote up to the next message.
fn failure_of(entries: &[Value]) -> Option<String> {
    let turn = entries.iter().take_while(|entry| entry["role"] != "user" || by_hook(entry));
    let last = turn.filter(|entry| entry["role"] == "assistant").last()?;
    (last["stopReason"] == "error").then(|| last["errorMessage"].as_str().unwrap_or_default().to_owned())
}

/// The text a turn answered with, from what it wrote up to the next message.
fn reply_of(entries: &[Value]) -> String {
    let turn = entries.iter().take_while(|entry| entry["role"] != "user" || by_hook(entry));
    let texts = turn.filter(|entry| entry["role"] == "assistant").filter_map(|entry| entry["content"].as_str());
    texts.filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}

/// `written` with an answer for every tool call of its last step. A model takes no call without one,
/// and one that was cut short may have done its work, so it is told so (as the shared harness does).
fn answered_steps(written: &[Value], now: i64) -> Vec<Value> {
    let mut steps = written.to_vec();
    let Some(last) = written.iter().rposition(|entry| entry["role"] == "assistant") else { return steps };
    let calls = written[last]["toolCalls"].as_array().map(Vec::as_slice).unwrap_or_default();
    let cut_short = calls.iter().filter(|call| !written[last..].iter().any(|entry| entry["toolCallId"] == call["id"]));
    steps.extend(cut_short.map(|call| {
        json!({
            "id": fresh_id("msg"),
            "role": "toolResult",
            "toolCallId": call["id"],
            "toolName": call["name"],
            "content": TOOL_INTERRUPTED,
            "isError": true,
            "createdAt": now,
        })
    }));
    steps
}

/// The durable conversations of this computer's Bots.
#[derive(Clone)]
pub(crate) struct BotSessions {
    dir: PathBuf,
    pauses: Arc<BotPauseStore>,
    active: ActiveBotTurns,
    events: broadcast::Sender<(String, Value)>,
    /// One change at a time, over every file.
    lock: Arc<Mutex<Shared>>,
    changed: Arc<Notify>,
}

#[derive(Default)]
struct Shared {
    /// Bots that are deleted or being deleted. Nothing more is written for them.
    closed: HashSet<String>,
    /// Those of them that are gone for good.
    forgotten: HashSet<String>,
    /// Bots whose turn could not be written down. Gone once a write works again.
    unsaved: HashMap<String, Unsaved>,
}

/// A change of a turn that is not on disk.
struct Unsaved {
    /// The turn whose end is lost. `None`: the next turn could not start.
    ended: Option<String>,
    error: String,
}

impl BotSessions {
    pub(crate) fn new(agent_dir: &Path, pauses: Arc<BotPauseStore>, active: ActiveBotTurns) -> Self {
        Self {
            dir: agent_dir.join("bot-service").join("sessions"),
            pauses,
            active,
            events: broadcast::channel(128).0,
            lock: Arc::default(),
            changed: Arc::default(),
        }
    }

    fn path(&self, bot_id: &str) -> PathBuf {
        self.dir.join(format!("{bot_id}.json"))
    }

    fn locked(&self) -> MutexGuard<'_, Shared> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn load(&self, bot_id: &str) -> Result<Session, String> {
        let stored = read_json::<Value>(&self.path(bot_id))?;
        let doc = match stored {
            Some(Value::Object(doc)) => doc,
            Some(_) => return Err(format!("The saved conversation of Bot {bot_id} is damaged.")),
            None => match json!({
                "version": 1,
                "botId": bot_id,
                "status": "idle",
                "runningSubmission": null,
                "interruptedSubmission": null,
                "entries": [],
                "completedRequestIds": [],
            }) {
                Value::Object(doc) => doc,
                _ => Map::new(),
            },
        };
        let mut session = Session { doc, changed: false };
        // A turn this process does not run was cut short when the last one ended.
        if session.running().is_some() && !self.active.is_running(bot_id) {
            let _ = session.interrupt();
        }
        Ok(session)
    }

    pub(crate) fn read<T>(&self, bot_id: &str, look: impl FnOnce(&Session) -> T) -> Result<T, String> {
        let _lock = self.locked();
        Ok(look(&self.load(bot_id)?))
    }

    /// Changes one Bot's conversation. Nothing is written when `change` fails or changes nothing, or
    /// once the Bot is deleted.
    pub(crate) fn update<T, E: From<String>>(
        &self,
        bot_id: &str,
        change: impl FnOnce(&mut Session) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut shared = self.locked();
        if shared.closed.contains(bot_id) {
            return Err("This Bot no longer exists.".to_owned().into());
        }
        let mut session = self.load(bot_id)?;
        let out = change(&mut session)?;
        if session.changed {
            crate::serve_startup::ensure_private_dir_0700(&self.dir)?;
            atomic_json(&self.path(bot_id), &Value::Object(session.doc))?;
            shared.unsaved.remove(bot_id);
            self.changed.notify_waiters();
        }
        Ok(out)
    }

    /// Closes the conversation of a Bot that is being deleted: it takes no message and nothing more is
    /// written. Whoever waits for an answer hears how it ended from [`Self::forget`] or
    /// [`Self::reopen`].
    pub(crate) fn close(&self, bot_id: &str) {
        self.locked().closed.insert(bot_id.to_owned());
    }

    /// The Bot could not be deleted after all, so its messages stand where they stood.
    pub(crate) fn reopen(&self, bot_id: &str) {
        self.locked().closed.remove(bot_id);
        self.changed.notify_waiters();
    }

    pub(crate) fn is_closed(&self, bot_id: &str) -> bool {
        self.locked().closed.contains(bot_id)
    }

    /// Tells whoever waits for `bot_id` that the start of its next turn, or the end of the turn
    /// `ended`, could not be written down.
    pub(crate) fn not_saved(&self, bot_id: &str, ended: Option<&str>, error: &str) {
        let mut shared = self.locked();
        if shared.closed.contains(bot_id) {
            return;
        }
        eprintln!("aiden: Bot {bot_id} could not save its turn: {error}");
        // The turn whose end is lost still counts when the next one can't start either.
        if ended.is_some() || !shared.unsaved.contains_key(bot_id) {
            let lost = Unsaved { ended: ended.map(ToOwned::to_owned), error: error.to_owned() };
            shared.unsaved.insert(bot_id.to_owned(), lost);
        }
        self.changed.notify_waiters();
    }

    /// The Bots whose next turn could not start because nothing could be written.
    pub(crate) fn not_started(&self) -> Vec<String> {
        let shared = self.locked();
        let lost = shared.unsaved.iter().filter(|(_, lost)| lost.ended.is_none());
        lost.map(|(bot_id, _)| bot_id.clone()).collect()
    }

    /// The next turn is tried again, so whoever asks now waits for that.
    pub(crate) fn start_again(&self, bot_id: &str) {
        let mut shared = self.locked();
        if shared.unsaved.get(bot_id).is_some_and(|lost| lost.ended.is_none()) {
            shared.unsaved.remove(bot_id);
        }
    }

    /// Deletes the conversation of a deleted Bot. A turn still ending writes nothing after this.
    pub(crate) fn forget(&self, bot_id: &str) {
        let mut shared = self.locked();
        shared.closed.insert(bot_id.to_owned());
        shared.forgotten.insert(bot_id.to_owned());
        shared.unsaved.remove(bot_id);
        drop(shared);
        drop(std::fs::remove_file(self.path(bot_id)));
        self.changed.notify_waiters();
    }

    /// Where a message stands now. `None` once the Bot is deleted. An error when that can't be known,
    /// or its turn could not be written down.
    pub(crate) fn submission(&self, bot_id: &str, submission_id: &str) -> Result<Option<Submission>, String> {
        let paused = self.pauses.get(bot_id).map_err(|e| e.to_string())?.is_some();
        let shared = self.locked();
        if shared.forgotten.contains(bot_id) {
            return Ok(None);
        }
        if shared.closed.contains(bot_id) {
            return Ok(Some(Submission::Pending { held: false }));
        }
        let found = self.load(bot_id)?.submission(submission_id, paused);
        match shared.unsaved.get(bot_id) {
            Some(lost) if lost.ended.as_deref() == Some(submission_id) => Err(lost.error.clone()),
            Some(lost) if lost.ended.is_none() && found == Submission::Pending { held: false } => {
                Err(lost.error.clone())
            }
            _ => Ok(Some(found)),
        }
    }

    /// Returns once a message's turn ended, or it can't go on until the person acts.
    pub(crate) async fn settled(&self, bot_id: &str, submission_id: &str) -> Result<Option<Submission>, String> {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            match self.submission(bot_id, submission_id)? {
                Some(Submission::Pending { held: false }) => changed.await,
                other => return Ok(other),
            }
        }
    }

    /// The person paused or unpaused a Bot: whoever waits for its messages looks again.
    pub(crate) fn pause_changed(&self) {
        self.changed.notify_waiters();
    }

    /// The Bots with messages nobody has answered yet.
    pub(crate) fn with_queued_messages(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let names = files.filter_map(|file| Some(file.file_name().to_str()?.strip_suffix(".json")?.to_owned()));
        names.filter(|bot_id| self.read(bot_id, |session| session.next().is_some()).unwrap_or(false)).collect()
    }

    /// The conversation with whether the Bot can take a message now.
    pub(crate) fn snapshot(&self, bot_id: &str) -> Result<Value, String> {
        let mut doc = self.read(bot_id, |session| session.doc.clone())?;
        let paused = self.pauses.get(bot_id).map_err(|e| e.to_string())?;
        let status = doc.get("status").and_then(Value::as_str).unwrap_or("idle");
        let state = if paused.is_some() { "unavailable" } else { status }.to_owned();
        doc.insert("state".to_owned(), Value::String(state));
        if let Some(pause) = paused {
            doc.insert("paused".to_owned(), json!({ "since": pause.since, "by": pause.by.as_str() }));
        }
        Ok(Value::Object(doc))
    }

    /// Tells every open screen what the conversation says now.
    pub(crate) fn emit(&self, bot_id: &str) {
        if let Ok(snapshot) = self.snapshot(bot_id) {
            drop(self.events.send((bot_id.to_owned(), snapshot)));
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<(String, Value)> {
        self.events.subscribe()
    }
}
