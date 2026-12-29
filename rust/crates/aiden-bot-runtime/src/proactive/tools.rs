//! Runtime tool candidates and helpers for proactive Bots (`#1130` / B-20):
//! - `routine_no_update` (`main/services/bot-routine-no-update.ts`)
//! - `await_event` (`main/services/bot-waits/tool.ts`)
//! - Per-routine pre-approved read-only connector action check (`bot-tool-assembly.ts`)
//! - Durable one-shot `consume_routine_no_update` over a [`DurableConversation`]
//! - Shared turn provenance checks (`owner_started`, `read_outside`) for direct routines & waits

use std::collections::HashSet;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bots::ingress::bot_history_tool_taints;
use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_bots::memory::transcript::PI_COMPACTION_KIND;
use aiden_bots::open_work::provenance::{input_from_answer_hook, input_holds_others_words};
use aiden_bots::proactive::{
    BOT_AWAIT_EVENT_TOOL_NAME, BOT_OPEN_WAITS_HEADER, BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND,
    BOT_ROUTINE_NO_UPDATE_ENTRY_KIND, BOT_ROUTINE_NO_UPDATE_TOOL_NAME, BOT_WAIT_MAX_TTL_HOURS, BOT_WAIT_NOTE_MAX_CHARS,
    BotWaitStore, CreateBotWaitInput, RoutineApprovedReadContext, RoutineNoUpdateTracker,
    routine_approved_read_call_allowed, routines_answer_brings_outside_words,
};
use aiden_bots::routine_notes::BOT_ROUTINE_NOTES_HEADER;
use aiden_bots::runtime_authority::BotRuntimeEffectiveAuthority;
use aiden_bots::types::BOT_ROUTINES_TOOL_NAME;
use aiden_json::Object;
use serde_json::{Value, json};

use crate::bot_execution_scope::bot_execution_scope;
use crate::bot_input_entry::{
    BOT_MESSAGE_INPUT_KIND, BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND,
    parse_bot_routine_input_origin,
};
use crate::bot_owner_request::{EVENT_TRIGGER_BLOCK_MARKER, bot_run_started_by_owner};
use crate::bot_session_service::BOT_NOTICE_ENTRY_KIND;
use crate::bot_tool_policy::{BotToolFacts, bot_turn_of_request};
use crate::durable_harness::{DurableConversation, EntryRecord, EntryScanOrder};
use crate::tools::connector_identity::serving_connection;
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, text_result, to_aiden};

/// Callback returning pre-approved read-only connector action slugs for `(bot_id, task_id)`.
pub type RoutineApprovedReadLookup = Arc<dyn Fn(&str, &str) -> Result<Option<Vec<String>>, String> + Send + Sync>;

/// Parse the schedule `taskId` out of a routine request id (`routine:<taskId>:<fireTime>[:retry-<n>]`).
pub fn bot_routine_task_id_of(request_id: &str) -> Option<&str> {
    let rest = request_id.strip_prefix("routine:")?;
    if rest.starts_with("chatdone:") {
        return None;
    }
    let (task_id, _) = rest.split_once(':')?;
    (!task_id.is_empty()).then_some(task_id)
}

/// Whether the calling turn was started directly by the person (`updateBotOwnerStarted`).
pub fn call_turn_is_owner_started(bot_id: &str, call: &BotToolCall) -> bool {
    let call_ids = call.request_ids().ok();
    let scope_ids = bot_execution_scope(Some(bot_id)).map(|scope| scope.request_ids);
    let call_refs: Option<Vec<Option<&str>>> =
        call_ids.as_ref().map(|ids| ids.iter().map(|id| id.as_deref()).collect());
    let scope_refs: Option<Vec<Option<&str>>> =
        scope_ids.as_ref().map(|ids| ids.iter().map(|id| Some(id.as_str())).collect());
    let call_ok = bot_run_started_by_owner(call_refs.as_deref());
    match scope_refs.as_deref() {
        Some(scope) => bot_run_started_by_owner(Some(scope)) && call_ok,
        None => call_ok,
    }
}

/// The text of an entry's user messages.
pub fn extract_user_text(model: &[Value]) -> String {
    let mut parts = Vec::new();
    for message in model {
        let Some(obj) = message.as_object() else { continue };
        if obj.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        match obj.get("content") {
            Some(Value::String(text)) => parts.push(text.as_str()),
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        parts.push(text);
                    }
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

/// Set on a compaction entry: `false` when nothing it summarizes came from outside.
pub const COMPACTED_OUTSIDE_CONTENT_KEY: &str = "outsideContent";

/// `entryBringsOutsideContent`: a tainting tool result, or an input the person alone did not write.
/// Unlike main, text a desktop chat sent the Bot counts too: that chat may have read a page. An answer
/// of `routines` counts only when it can repeat a suggestion written after such a read, and a summary
/// only when what it summarizes did: main counts each one, so every Bot with a long chat would ask.
pub fn entry_brings_outside_content(entry: &EntryRecord) -> bool {
    if entry.kind == PI_COMPACTION_KIND {
        let outside = entry.data.as_ref().and_then(|data| data.get(COMPACTED_OUTSIDE_CONTENT_KEY));
        return outside.and_then(Value::as_bool) != Some(false);
    }
    for message in &entry.model {
        if message.get("role").and_then(Value::as_str) == Some("toolResult")
            && let Some(name) = message.get("toolName").and_then(Value::as_str)
            && (bot_history_tool_taints(name)
                || (name == BOT_ROUTINES_TOOL_NAME && routines_answer_brings_outside_words(message)))
        {
            return true;
        }
    }
    if entry.kind == BOT_PEER_INPUT_KIND
        || entry.kind == BOT_MESSAGE_INPUT_KIND
        || input_holds_others_words(entry.data.as_ref(), &extract_user_text(&entry.model))
    {
        return true;
    }
    if entry.kind == BOT_ROUTINE_INPUT_KIND {
        let origin =
            entry.data.as_ref().and_then(|data| data.get("routineOrigin")).and_then(parse_bot_routine_input_origin);
        let Some(origin) = origin else {
            return true;
        };
        if origin.kind == "event" || origin.model_authored_prompt {
            return true;
        }
        let text = extract_user_text(&entry.model);
        if text.starts_with(BOT_ROUTINE_NOTES_HEADER)
            || text.contains(BOT_OPEN_WAITS_HEADER)
            || text.contains("<open_waits>")
            || text.contains(EVENT_TRIGGER_BLOCK_MARKER)
        {
            return true;
        }
    }
    if entry.kind != BOT_PERSON_INPUT_KIND
        && entry.kind != "pi.user"
        && entry.kind != BOT_ROUTINE_INPUT_KIND
        && entry.model.iter().any(|message| message.get("role").and_then(Value::as_str) == Some("user"))
    {
        return true;
    }
    false
}

/// Whether the calling conversation's committed entries brought untrusted outside content.
/// Mirrors `updateBotReadOutside` in `main/services/bot-settings-changes/tool.ts`.
/// `full_entries` is already newest-first (`EntryScanOrder::Descending`); fail-closed (`true`)
/// whenever entries or run input ids cannot be read.
///
/// The scan stops at an entry only when a run input id names it. The Bot runtime names a run's inputs
/// by request id (`runInputIds` in `bot-extension.ts`), never by entry id, so there, as in the
/// Electron app, one outside read holds for the rest of the conversation: the page is still in the
/// model's context on the next message.
pub fn call_turn_read_outside(call: &BotToolCall) -> bool {
    let Some(read_entries) = &call.full_entries else {
        return true;
    };
    let Ok(entries) = read_entries() else {
        return true;
    };
    let run_input_ids = match &call.run_input_ids {
        Some(read) => match read() {
            Ok(ids) => Some(ids),
            Err(_) => return true,
        },
        None => None,
    };
    let mut remaining_run_inputs: Option<HashSet<String>> =
        run_input_ids.filter(|ids| !ids.is_empty()).map(|ids| ids.into_iter().collect());

    for entry in &entries {
        if entry_brings_outside_content(entry) {
            return true;
        }
        if let Some(remaining) = remaining_run_inputs.as_mut() {
            let entry_id = entry.id.to_string();
            if remaining.remove(&entry_id) && remaining.is_empty() {
                break;
            }
        } else if (entry.kind == BOT_PERSON_INPUT_KIND || entry.kind == "pi.user")
            && !input_from_answer_hook(entry.data.as_ref(), &extract_user_text(&entry.model))
        {
            break;
        }
    }
    false
}

/// Check whether an unattended routine MCP call is covered by the routine's pre-approved read-only
/// connector action scope (`routineApprovedReadCallAllowed` wiring in `bot-tool-assembly.ts`).
pub fn routine_call_approved_read(
    lookup: Option<&RoutineApprovedReadLookup>,
    bot_id: &str,
    tool_name: &str,
    args: &Value,
    request_ids: &[Option<String>],
    has_routine_inputs: bool,
    facts: &BotToolFacts,
    authority: &BotRuntimeEffectiveAuthority,
) -> bool {
    let Some(lookup) = lookup else { return false };
    if !has_routine_inputs || request_ids.is_empty() || !tool_name.contains("__") {
        return false;
    }
    let mut single_task_id: Option<&str> = None;
    for id in request_ids {
        let Some(id_str) = id.as_deref() else { return false };
        let turn = bot_turn_of_request(Some(id_str));
        if !turn.routine || turn.peer {
            return false;
        }
        let Some(task_id) = bot_routine_task_id_of(id_str) else { return false };
        match single_task_id {
            None => single_task_id = Some(task_id),
            Some(prev) if prev == task_id => {}
            Some(_) => return false,
        }
    }
    let Some(task_id) = single_task_id else { return false };
    let Ok(Some(approved)) = lookup(bot_id, task_id) else { return false };
    let Ok(mcp_tools) = (facts.mcp_tools)() else { return false };
    let Some(grant) = mcp_tools.get(tool_name) else { return false };
    // A descriptor that can't be read may say the tool changes things (bot-tool-assembly.ts:526-530).
    let Ok(descriptor) = facts.mcp_tool_descriptor.as_ref().map_or(Ok(None), |f| f(tool_name)) else { return false };
    let is_composio = descriptor.as_ref() == Some(&bot_composio_service_descriptor());
    let destructive = descriptor
        .as_ref()
        .and_then(|d| d.annotations.as_ref())
        .and_then(|a| a.get("destructiveHint"))
        .and_then(aiden_json::Value::as_bool)
        == Some(true);
    let Ok(connection) = serving_connection(facts, authority, tool_name, grant) else { return false };
    routine_approved_read_call_allowed(
        Some(&approved),
        Some(args),
        &RoutineApprovedReadContext {
            is_composio_service: is_composio,
            server_id: connection.map(|c| c.source_id.as_str()),
            remote_name: Some(grant.name.as_str()),
            destructive,
        },
    )
}

/// Async wrapper for [`routine_call_approved_read`] called from `bot_tool_assembly.rs`.
pub async fn routine_call_approved_read_async(
    eligible: bool,
    slot: &std::sync::Mutex<Option<RoutineApprovedReadLookup>>,
    bot_id: &str,
    tool_name: &str,
    call: &crate::bot_tool_assembly::BotAssemblyCall,
    facts: &BotToolFacts,
    authority: &BotRuntimeEffectiveAuthority,
) -> bool {
    if !eligible {
        return false;
    }
    let lookup = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let has_routine = match &call.has_routine_inputs {
        Some(c) => c().await.unwrap_or(false),
        None => false,
    };
    routine_call_approved_read(
        lookup.as_ref(),
        bot_id,
        tool_name,
        &call.args,
        call.request_ids.as_deref().unwrap_or(&[]),
        has_routine,
        facts,
        authority,
    )
}

/// Whether `kind` is an internal `routine_no_update` bookkeeping entry hidden from transcripts.
pub fn is_routine_no_update_entry_kind(kind: &str) -> bool {
    kind == BOT_ROUTINE_NO_UPDATE_ENTRY_KIND || kind == BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND
}

/// Pick the turn index a `silent` notice targets: exact `entryId` match, else newest non-person turn.
pub fn resolve_silent_notice_target<'a>(
    data: &serde_json::Map<String, Value>,
    turns: impl DoubleEndedIterator<Item = (usize, Option<&'a str>, bool)>,
) -> Option<usize> {
    let entries: Vec<(usize, Option<&'a str>, bool)> = turns.collect();
    if let Some(eid) = data.get("entryId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return entries.iter().find(|(_, id, _)| *id == Some(eid)).map(|(idx, _, _)| *idx);
    }
    entries.iter().rev().find(|(_, _, is_person)| !*is_person).map(|(idx, _, _)| *idx)
}

/// Pull the active-turn checkpoint boundary back when a trailing `silent` notice targets an earlier
/// entry (e.g. a silent routine notice appended after a person turn already started).
pub fn adjust_boundary_for_silent_notices(entries: &[EntryRecord], mut boundary: usize) -> usize {
    for record in &entries[boundary..] {
        if record.kind != BOT_NOTICE_ENTRY_KIND {
            continue;
        }
        let Some(data) = record.data.as_ref().and_then(Value::as_object) else {
            continue;
        };
        if data.get("notice").and_then(Value::as_str) != Some("silent") {
            continue;
        }
        let target_idx = if let Some(eid) = data.get("entryId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            entries[..boundary].iter().position(|e| e.id.to_string() == eid)
        } else {
            entries[..boundary].iter().rposition(|e| e.kind == BOT_ROUTINE_INPUT_KIND || e.kind == BOT_PEER_INPUT_KIND)
        };
        if let Some(mut idx) = target_idx {
            while idx > 0
                && entries[idx - 1].kind == BOT_NOTICE_ENTRY_KIND
                && matches!(
                    entries[idx - 1].data.as_ref().and_then(|d| d.get("notice")).and_then(Value::as_str),
                    Some("routine" | "hidden_input")
                )
            {
                idx -= 1;
            }
            boundary = boundary.min(idx);
        }
    }
    boundary
}

/// Atomically scan and consume an unconsumed durable `routine_no_update` marker for `request_id`
/// in `conversation`, appending `aiden.routine-no-update-consumed` so restart fallback is one-shot.
pub fn consume_routine_no_update_in_conversation(
    conversation: &DurableConversation,
    request_id: &str,
) -> Result<bool, String> {
    if request_id.is_empty() {
        return Ok(false);
    }
    let mut unconsumed = false;
    let mut cursor: Option<u64> = None;
    loop {
        let page = conversation.entries(EntryScanOrder::Ascending, 200, cursor).map_err(|error| error.to_string())?;
        for entry in &page.items {
            if entry.data.as_ref().and_then(|d| d.get("requestId")).and_then(Value::as_str) != Some(request_id) {
                continue;
            }
            if entry.kind == BOT_ROUTINE_NO_UPDATE_ENTRY_KIND {
                unconsumed = true;
            } else if entry.kind == BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND {
                unconsumed = false;
            }
        }
        if page.next.is_none() {
            break;
        }
        cursor = page.next;
    }
    if !unconsumed {
        return Ok(false);
    }
    conversation
        .append_entry(BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND, Some(json!({ "requestId": request_id })), Vec::new())
        .map_err(|error| error.to_string())?;
    Ok(true)
}

// =========================================================================
// `routine_no_update` tool candidate
// =========================================================================

struct RoutineNoUpdateTool {
    bot_id: String,
    tracker: RoutineNoUpdateTracker,
    call: Option<BotToolCall>,
    parameters: aiden_json::Value,
}

impl RoutineNoUpdateTool {
    fn new(bot_id: &str, tracker: RoutineNoUpdateTracker, call: Option<BotToolCall>) -> Self {
        let schema = json!({
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "maxLength": 200,
                    "description": "Optional brief internal note on why nothing needed reporting."
                }
            },
            "additionalProperties": false
        });
        Self { bot_id: bot_id.to_owned(), tracker, call, parameters: to_aiden(&schema) }
    }
}

#[async_trait::async_trait]
impl AgentTool for RoutineNoUpdateTool {
    fn name(&self) -> &str {
        BOT_ROUTINE_NO_UPDATE_TOOL_NAME
    }

    fn label(&self) -> &str {
        "No routine update"
    }

    fn description(&self) -> &str {
        "Call this during a routine run when there is nothing noteworthy to report to the person. \
         Calling this marks the run quiet so no notification or unread badge is raised."
    }

    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let Some(call) = &self.call else {
            return Err(ToolFailure("routine_no_update needs a live routine run.".to_owned()));
        };
        let raw = arguments_to_serde(&arguments);
        if !raw.is_object() {
            return Err(ToolFailure("Invalid routine_no_update arguments.".to_owned()));
        }
        let raw_ids = call.request_ids().unwrap_or_default();
        let mut unique: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for id in raw_ids.into_iter().flatten() {
            if !id.is_empty() && seen.insert(id.clone()) {
                unique.push(id);
            }
        }
        if unique.len() != 1 {
            let msg = if unique.is_empty() {
                "Could not identify a single routine run to mark quiet."
            } else {
                "Multiple requests were coalesced into this run; routine_no_update only silences a single uncoalesced routine run."
            };
            return Ok(text_result(msg));
        }
        let request_id = &unique[0];
        self.tracker.mark(&self.bot_id, request_id);
        if let Some(append) = &call.append_entry {
            let _ = append(BOT_ROUTINE_NO_UPDATE_ENTRY_KIND, json!({ "requestId": request_id }));
        }
        Ok(text_result("Quiet turn recorded. Reply with exactly [SILENT] and nothing else."))
    }
}

/// Build the `routine_no_update` tool candidate (`routineNoUpdateCandidate`).
pub fn routine_no_update_candidate(bot_id: &str, tracker: RoutineNoUpdateTracker) -> BotToolCandidate {
    let tool = Arc::new(RoutineNoUpdateTool::new(bot_id, tracker.clone(), None));
    let bot_id = bot_id.to_owned();
    BotToolCandidate::bound(tool, Some(BotToolReplay::Safe), move |call| {
        Arc::new(RoutineNoUpdateTool::new(&bot_id, tracker.clone(), Some(call)))
    })
}

// =========================================================================
// `await_event` tool candidate
// =========================================================================

/// Dependencies for [`bot_await_event_candidate`].
#[derive(Clone)]
pub struct BotAwaitEventToolDeps {
    pub store: BotWaitStore,
    pub owner_started: Arc<dyn Fn(&BotToolCall) -> bool + Send + Sync>,
    pub read_outside: Arc<dyn Fn(&BotToolCall) -> bool + Send + Sync>,
}

impl BotAwaitEventToolDeps {
    /// Standard dependencies using [`call_turn_is_owner_started`] and [`call_turn_read_outside`].
    pub fn standard(bot_id: &str, store: BotWaitStore) -> Self {
        let bot_owned = bot_id.to_owned();
        Self {
            store,
            owner_started: Arc::new(move |call| call_turn_is_owner_started(&bot_owned, call)),
            read_outside: Arc::new(call_turn_read_outside),
        }
    }
}

struct AwaitEventTool {
    bot_id: String,
    deps: BotAwaitEventToolDeps,
    call: Option<BotToolCall>,
    parameters: aiden_json::Value,
}

impl AwaitEventTool {
    fn new(bot_id: &str, deps: BotAwaitEventToolDeps, call: Option<BotToolCall>) -> Self {
        let schema = json!({
            "type": "object",
            "properties": {
                "action": { "anyOf": [{ "const": "open", "type": "string" }, { "const": "list", "type": "string" }, { "const": "close", "type": "string" }] },
                "note": { "type": "string", "maxLength": BOT_WAIT_NOTE_MAX_CHARS, "description": "What to check or finish when woken (open)." },
                "routineId": { "type": "string", "description": "Optional routine id from routines list that should wake this wait (open)." },
                "ttlHours": { "type": "number", "minimum": 1, "maximum": BOT_WAIT_MAX_TTL_HOURS, "description": "Hours before the wait expires (default 168 / 7 days)." },
                "waitId": { "type": "string", "description": "Exact wait id from list or open waits block (close)." }
            },
            "required": ["action"],
            "additionalProperties": false
        });
        Self { bot_id: bot_id.to_owned(), deps, call, parameters: to_aiden(&schema) }
    }
}

#[async_trait::async_trait]
impl AgentTool for AwaitEventTool {
    fn name(&self) -> &str {
        BOT_AWAIT_EVENT_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Await event"
    }

    fn description(&self) -> &str {
        "Track open async waits that future routine runs wake and resolve. \
         Actions: open (note, optional routineId, optional ttlHours up to 720) records a pending follow-up on a person-started turn; \
         list shows open waits; close (waitId) marks a wait resolved once handled."
    }

    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let Some(call) = &self.call else {
            return Err(ToolFailure("await_event needs a live Bot conversation.".to_owned()));
        };
        let raw = arguments_to_serde(&arguments);
        let Some(params) = raw.as_object() else {
            return Err(ToolFailure("Invalid await_event arguments.".to_owned()));
        };
        match params.get("action").and_then(Value::as_str) {
            Some("list") => {
                let waits = self.deps.store.list(&self.bot_id).map_err(ToolFailure)?;
                let projected: Vec<Value> = waits
                    .into_iter()
                    .map(|wait| {
                        let mut obj = json!({
                            "id": wait.id,
                            "note": wait.note,
                            "expiresAt": aiden_fs::time::iso_string(wait.expires_at),
                        });
                        if let Some(routine_id) = wait.routine_id {
                            obj["routineId"] = json!(routine_id);
                        }
                        obj
                    })
                    .collect();
                Ok(text_result(json!({ "waits": projected }).to_string()))
            }
            Some("close") => {
                let Some(wait_id) =
                    params.get("waitId").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                else {
                    return Err(ToolFailure("close requires waitId.".to_owned()));
                };
                let closed = self.deps.store.close(&self.bot_id, wait_id).map_err(ToolFailure)?;
                Ok(text_result(json!({ "ok": closed, "waitId": wait_id }).to_string()))
            }
            Some("open") => {
                if !(self.deps.owner_started)(call) {
                    return Ok(text_result(
                        json!({
                            "ok": false,
                            "code": "not_person_turn",
                            "error": "Only a turn the person started can open a new wait."
                        })
                        .to_string(),
                    ));
                }
                if (self.deps.read_outside)(call) {
                    return Ok(text_result(
                        json!({
                            "ok": false,
                            "code": "outside_content_tainted",
                            "error": "Cannot open a new persistent wait after reading untrusted outside content."
                        })
                        .to_string(),
                    ));
                }
                let Some(note) = params.get("note").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                    return Err(ToolFailure("open requires a non-empty note.".to_owned()));
                };
                let routine_id = params.get("routineId").and_then(Value::as_str).map(str::to_owned);
                let ttl_hours = params.get("ttlHours").and_then(Value::as_f64);
                let created = self
                    .deps
                    .store
                    .open(&self.bot_id, CreateBotWaitInput { note: note.to_owned(), routine_id, ttl_hours })
                    .map_err(ToolFailure)?;
                let mut wait_json = json!({
                    "id": created.id,
                    "note": created.note,
                    "expiresAt": aiden_fs::time::iso_string(created.expires_at),
                });
                if let Some(routine_id) = created.routine_id {
                    wait_json["routineId"] = json!(routine_id);
                }
                Ok(text_result(json!({ "ok": true, "wait": wait_json }).to_string()))
            }
            _ => Err(ToolFailure("Invalid await_event action.".to_owned())),
        }
    }
}

/// Build the `await_event` tool candidate (`botAwaitEventCandidate`).
pub fn bot_await_event_candidate(bot_id: &str, deps: BotAwaitEventToolDeps) -> BotToolCandidate {
    let tool = Arc::new(AwaitEventTool::new(bot_id, deps.clone(), None));
    let bot_id = bot_id.to_owned();
    BotToolCandidate::bound(tool, Some(BotToolReplay::Unsafe), move |call| {
        Arc::new(AwaitEventTool::new(&bot_id, deps.clone(), Some(call)))
    })
}

/// Convert a session issued routine origin into the claim-model `BotRoutineInputOrigin`.
pub fn routine_origin_for_claim(
    issued: &aiden_bots::open_work::provenance::IssuedBotRoutineInputOrigin,
) -> aiden_bots::routine_models::BotRoutineInputOrigin {
    aiden_bots::routine_models::BotRoutineInputOrigin {
        version: issued.origin.version as u8,
        bot_id: issued.origin.bot_id.clone(),
        routine_id: issued.origin.routine_id.clone(),
        run_id: issued.origin.run_id.clone(),
        kind: issued.origin.kind.clone(),
        model_authored_prompt: issued.origin.model_authored_prompt,
    }
}
