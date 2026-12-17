//! Open Work Bot tool (`main/services/bot-open-work/tool.ts`).

#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_core::{IdSource, RandomIds};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::capability::abort::BotAbortSignal;
use crate::capability::shared::sha256_hex;
use crate::memory::transcript::ToolDeclaration;
use crate::open_work::parse::parse_bot_open_work_mutation;
use crate::open_work::provenance::{
    BotOpenWorkRoutineOriginFn, BotToolCallEntry, BotToolCallSubmission, resolve_bot_open_work_origin,
};
use crate::open_work::service::BotOpenWorkService;
use crate::open_work::store::BotOpenWorkOrigin;
use crate::open_work::types::{BotOpenWorkEditPatch, BotOpenWorkMutation, BotOpenWorkState};

/// Tool name (`open_work`).
pub const BOT_OPEN_WORK_TOOL: &str = "open_work";

/// Arguments accepted by the `open_work` Bot tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotOpenWorkToolArgs {
    /// `"list" | "add" | "edit" | "dismiss"`.
    pub action: String,
    /// Optional index into current run's inputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_index: Option<usize>,
    /// Target item id for `edit`/`dismiss`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Expected item revision for `edit`/`dismiss`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Item title for `add`/`edit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Item note for `add`/`edit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Item state for `edit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<BotOpenWorkState>,
    /// Waiting reason for `edit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
}

/// Reads or stores one named memo of the calling durable task.
pub type BotOpenWorkMemoFn = Arc<dyn Fn(&str, Value) -> Result<Value, String> + Send + Sync>;

/// Call-scoped context bound to one `open_work` tool invocation (with durable memo).
pub struct BotOpenWorkCallContext {
    /// Abort signal.
    pub signal: Option<BotAbortSignal>,
    /// Active run request ids.
    pub run_request_ids: Vec<String>,
    /// Active run submissions.
    pub submissions: Vec<BotToolCallSubmission>,
    /// Context entries.
    pub entries: Vec<BotToolCallEntry>,
    /// Whether this call is running inside a terminal peer return turn.
    pub is_peer_return: bool,
    /// The durable task memo. Without one, memos live only as long as this context.
    pub durable_memo: Option<BotOpenWorkMemoFn>,
    memos: Mutex<HashMap<String, Value>>,
}

impl BotOpenWorkCallContext {
    /// Construct a new call context.
    pub fn new(
        run_request_ids: Vec<String>,
        submissions: Vec<BotToolCallSubmission>,
        entries: Vec<BotToolCallEntry>,
    ) -> Self {
        Self {
            signal: None,
            run_request_ids,
            submissions,
            entries,
            is_peer_return: false,
            durable_memo: None,
            memos: Mutex::new(HashMap::new()),
        }
    }

    fn memo(&self, name: &str, candidate: Value) -> Result<Value, String> {
        if let Some(durable) = &self.durable_memo {
            return durable(name, candidate);
        }
        let mut map = self.memos.lock().unwrap_or_else(|e| e.into_inner());
        Ok(map.entry(name.to_owned()).or_insert(candidate).clone())
    }
}

/// Ports for [`BotOpenWorkTool`].
pub struct BotOpenWorkToolPorts<'a> {
    /// Open Work service.
    pub service: Arc<BotOpenWorkService>,
    /// Routine origin verifier.
    pub routine_origin: BotOpenWorkRoutineOriginFn<'a>,
    /// Optional peer origin verifier.
    pub peer_origin: Option<&'a dyn Fn(&str) -> Result<BotOpenWorkOrigin, String>>,
}

/// The `open_work` declaration.
pub fn open_work_tool_declaration() -> ToolDeclaration {
    let text = || json!({ "type": "string" });
    let choice = |names: &[&str]| json!({ "anyOf": names.iter().map(|name| json!({ "type": "string", "const": name })).collect::<Vec<_>>() });
    ToolDeclaration {
        name: BOT_OPEN_WORK_TOOL.into(),
        description: "Track explicit tasks from the current accepted person request or routine. List records first to obtain item IDs/revisions; add a responsibility, update it, or dismiss it. Do not add ideas/FYIs or claim completion without evidence. Sources and execution links are verified by the host; this tool never schedules work.".into(),
        parameters: json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": choice(&["list", "add", "edit", "dismiss"]),
                "sourceIndex": { "type": "integer", "minimum": 0, "maximum": 63 },
                "id": text(),
                "revision": text(),
                "title": text(),
                "note": text(),
                "state": choice(&["open", "waiting", "done", "dismissed"]),
                "waitingReason": text()
            },
            "additionalProperties": false
        }),
    }
}

/// Bound `open_work` Bot tool (`botOpenWorkCandidate`).
pub struct BotOpenWorkTool<'a> {
    bot_id: String,
    ports: BotOpenWorkToolPorts<'a>,
}

impl<'a> BotOpenWorkTool<'a> {
    /// Construct a new `open_work` tool for `bot_id`.
    pub fn new(bot_id: impl Into<String>, ports: BotOpenWorkToolPorts<'a>) -> Self {
        Self { bot_id: bot_id.into(), ports }
    }

    /// Execute one `open_work` tool call with durable replay memoization.
    pub fn execute(&self, call: &BotOpenWorkCallContext, args: &BotOpenWorkToolArgs) -> Result<String, String> {
        let origin = resolve_bot_open_work_origin(
            &self.bot_id,
            call.signal.as_ref(),
            &call.run_request_ids,
            &call.submissions,
            &call.entries,
            args.source_index,
            self.ports.routine_origin,
            self.ports.peer_origin,
        )?;
        if args.action == "add" && call.is_peer_return {
            return Err("A terminal peer return may update existing work but cannot create a new task.".to_owned());
        }
        if args.action == "list" {
            let snapshot = self.ports.service.tool_snapshot(&self.bot_id)?;
            return serde_json::to_string(&snapshot).map_err(|e| e.to_string());
        }
        let sig_payload = json!({ "args": args, "origin": &origin });
        let signature = sha256_hex(serde_json::to_string(&sig_payload).unwrap_or_default().as_bytes());
        let snapshot = self.ports.service.tool_snapshot(&self.bot_id)?;
        let mutation_id = RandomIds.uuid();
        let command = match args.action.as_str() {
            "add" => BotOpenWorkMutation::Add {
                mutation_id,
                expected_revision: snapshot.revision,
                title: args.title.clone().ok_or_else(|| "Invalid Open work data.".to_owned())?,
                note: args.note.clone(),
            },
            "dismiss" => BotOpenWorkMutation::Dismiss {
                mutation_id,
                id: args.id.clone().ok_or_else(|| "Invalid Open work data.".to_owned())?,
                expected_revision: args.revision.clone().ok_or_else(|| "Invalid Open work data.".to_owned())?,
            },
            "edit" => BotOpenWorkMutation::Edit {
                mutation_id,
                id: args.id.clone().ok_or_else(|| "Invalid Open work data.".to_owned())?,
                expected_revision: args.revision.clone().ok_or_else(|| "Invalid Open work data.".to_owned())?,
                patch: BotOpenWorkEditPatch {
                    title: args.title.clone(),
                    note: args.note.clone(),
                    state: args.state,
                    waiting_reason: args.waiting_reason.clone(),
                },
            },
            _ => return Err("Invalid Open work action.".to_owned()),
        };

        let command = parse_bot_open_work_mutation(&json!(command))?;
        let memo = call.memo("aiden.open-work.mutation.v1", json!({ "signature": &signature, "command": &command }))?;
        if memo.get("signature").and_then(Value::as_str) != Some(signature.as_str()) {
            return Err("This replay changed its Open work arguments or source.".to_owned());
        }
        if let Some(sig) = &call.signal
            && sig.aborted()
        {
            return Err(sig.reason());
        }
        let memo_cmd: BotOpenWorkMutation =
            serde_json::from_value(memo["command"].clone()).map_err(|e| e.to_string())?;
        let result = self.ports.service.mutate_by_bot(&self.bot_id, memo_cmd, origin)?;
        serde_json::to_string(&result).map_err(|e| e.to_string())
    }
}
