//! The `bot_memory` tool: `main/services/bot-memory/tool.ts`.
//!
//! Main-owned and needs no file authority or approval: it writes only this Bot's own memory
//! files. One call applies a batch to one store atomically; the budget is checked on the final
//! result. Replay is `unsafe`.

use std::sync::Arc;

use serde_json::{Value, json};

use super::files::{format_count, memory_limit, used_chars};
use super::reach_out_claims::{BOT_MEMORY_REACH_OUT_CLAIM_ERROR, bot_memory_claims_no_reach_out};
use super::service::BotMemoryAccess;
use super::store::{BotMemoryApplyOptions, BotMemoryApplyResult, BotMemoryOperation, MemoryFence};
use super::transcript::{
    BOT_INTRO_REQUEST_PREFIX, BotToolEntry, CancelSignal, ContentPart, MemoryTool, ToolDeclaration, ToolOutput,
    ToolReplay, is_bot_message_request_id,
};
use super::types::{BotMemoryError, BotMemoryTarget};
use crate::messages::shared::BOT_CHAT_BRIDGE_REQUEST_PREFIX;

/// `BOT_MEMORY_TOOL_NAME`.
pub const BOT_MEMORY_TOOL_NAME: &str = "bot_memory";
/// `BOT_MEMORY_MAX_OPERATIONS`.
pub const BOT_MEMORY_MAX_OPERATIONS: usize = 8;

const DESCRIPTION: &str = "Save what will matter in future conversations with this person. Saved memory is shown to you at the start of every conversation, so keep it short and useful.\n\nTARGETS: 'user' is the person's profile: who they are, how they like to be helped and spoken to, standing preferences, daily rhythm. 'memory' is your working notes: their projects, work and the people and places in their life, background you looked up for them, promises and follow-ups you made, and what you learned about helping them well. Keep 'user' to the essentials and put the rest in 'memory'.\n\nSAVE: durable facts, standing preferences, commitments you made. SKIP: one-off requests, anything already in your instructions, passwords or other secrets, raw dumps, progress on the current task.\n\nWrite declarative facts (\"Prefers short answers.\"), never commands to yourself.\n\nHOW: make every change in ONE call. List all operations; they apply together and the size and entry-count limits (at most 64 entries per target) are checked only on the final result. 'replace' and 'remove' locate one entry by 'match' (its exact text, or a part of it that only that entry contains). For 'replace', 'content' is the WHOLE new entry.\n\nIF FULL: the call is refused and shows the store's entries. Retry as ONE call that removes, shortens or merges stale entries and adds the new one.";

const ADD_ONLY_NOTE: &str = "\n\nOnly 'add' is available here.";

/// `BotMemoryToolOptions`.
#[derive(Clone, Default)]
pub struct BotMemoryToolOptions {
    /// Background review and compaction flush: `replace` and `remove` are refused.
    pub add_only: bool,
    /// The writer's authority fence.
    pub assert_current: Option<MemoryFence>,
    /// Whether the Bot has routines now.
    pub can_schedule: Option<Arc<dyn Fn() -> Result<bool, BotMemoryError> + Send + Sync>>,
}

impl BotMemoryToolOptions {
    /// Default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add-only mode.
    pub fn add_only(mut self) -> Self {
        self.add_only = true;
        self
    }

    /// Set the authority fence.
    pub fn with_assert_current(mut self, fence: MemoryFence) -> Self {
        self.assert_current = Some(fence);
        self
    }

    /// Set the routines check.
    pub fn with_can_schedule(mut self, check: Arc<dyn Fn() -> Result<bool, BotMemoryError> + Send + Sync>) -> Self {
        self.can_schedule = Some(check);
        self
    }
}

/// The tool's parameters schema, in the order the TypeScript declares it.
pub fn bot_memory_parameters() -> Value {
    let literals = |values: &[&str]| -> Value {
        values.iter().map(|value| json!({"type": "string", "const": value})).collect::<Vec<_>>().into()
    };
    json!({
        "type": "object",
        "required": ["target", "operations"],
        "properties": {
            "target": {
                "anyOf": literals(&["memory", "user"]),
                "description": "'user' for facts about the person, 'memory' for your own notes."
            },
            "operations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": {"anyOf": literals(&["add", "replace", "remove"])},
                        "content": {
                            "type": "string",
                            "description": "The entry text for 'add', or the WHOLE new entry for 'replace'."
                        },
                        "match": {
                            "type": "string",
                            "description": "For 'replace' and 'remove': the entry's text, or a part only that entry contains."
                        }
                    }
                },
                "minItems": 1,
                "maxItems": BOT_MEMORY_MAX_OPERATIONS,
                "description": "Applied together, in order."
            }
        }
    })
}

fn format_usage(texts: &[String], target: BotMemoryTarget) -> String {
    format!("{}/{}", format_count(used_chars(texts)), format_count(memory_limit(target)))
}

fn result_of(value: Value, changed: usize, targets: Vec<BotMemoryTarget>, is_error: bool) -> ToolOutput {
    ToolOutput {
        content: vec![ContentPart::Text { text: value.to_string() }],
        details: json!({
            "changed": changed,
            "targets": targets.iter().map(|target| target.as_str()).collect::<Vec<_>>(),
        }),
        is_error,
    }
}

/// The model-facing JSON for an applied batch.
pub fn bot_memory_tool_result(result: &BotMemoryApplyResult) -> ToolOutput {
    if result.ok {
        return result_of(
            json!({
                "ok": true,
                "target": result.target.as_str(),
                "changed": result.changed,
                "usage": format_usage(&result.texts, result.target),
                "entries": result.texts,
            }),
            result.changed,
            if result.changed > 0 { vec![result.target] } else { Vec::new() },
            false,
        );
    }
    let mut value = json!({
        "ok": false,
        "code": result.code.map(|code| code.as_str()).unwrap_or("invalid"),
        "target": result.target.as_str(),
        "usage": format_usage(&result.texts, result.target),
        "error": result.error.clone().unwrap_or_default(),
        "entries": result.texts,
    });
    if let Some(candidates) = &result.candidates
        && let Some(object) = value.as_object_mut()
    {
        object.insert("candidates".to_owned(), json!(candidates));
    }
    result_of(value, 0, Vec::new(), true)
}

fn to_operations(raw: &[Value]) -> Result<Vec<BotMemoryOperation>, String> {
    let mut operations = Vec::with_capacity(raw.len());
    for (index, operation) in raw.iter().enumerate() {
        let action = operation.get("action").and_then(Value::as_str).unwrap_or("");
        let label = format!("Operation {} ({action})", index + 1);
        match action {
            "add" => {
                let Some(content) = operation.get("content").and_then(Value::as_str) else {
                    return Err(format!("{label} needs 'content'."));
                };
                operations.push(BotMemoryOperation::Add { content: content.to_owned() });
            }
            "replace" => {
                let (Some(match_text), Some(content)) =
                    (operation.get("match").and_then(Value::as_str), operation.get("content").and_then(Value::as_str))
                else {
                    return Err(format!("{label} needs 'match' and 'content'."));
                };
                operations.push(BotMemoryOperation::Replace {
                    match_text: match_text.to_owned(),
                    content: content.to_owned(),
                });
            }
            _ => {
                let Some(match_text) = operation.get("match").and_then(Value::as_str) else {
                    return Err(format!("{label} needs 'match'."));
                };
                operations.push(BotMemoryOperation::Remove { match_text: match_text.to_owned() });
            }
        }
    }
    Ok(operations)
}

/// The `bot_memory` tool for one Bot.
pub struct BotMemoryTool {
    bot_id: String,
    memory: Arc<dyn BotMemoryAccess>,
    options: BotMemoryToolOptions,
}

impl BotMemoryTool {
    /// A tool writing `bot_id`'s memory.
    pub fn new(bot_id: impl Into<String>, memory: Arc<dyn BotMemoryAccess>, options: BotMemoryToolOptions) -> Self {
        Self { bot_id: bot_id.into(), memory, options }
    }
}

impl MemoryTool for BotMemoryTool {
    fn declaration(&self) -> ToolDeclaration {
        ToolDeclaration {
            name: BOT_MEMORY_TOOL_NAME.to_owned(),
            description: if self.options.add_only {
                format!("{DESCRIPTION}{ADD_ONLY_NOTE}")
            } else {
                DESCRIPTION.to_owned()
            },
            parameters: bot_memory_parameters(),
        }
    }

    fn execute(&self, _call_id: &str, params: &Value, signal: &CancelSignal) -> Result<ToolOutput, BotMemoryError> {
        let target_text = params.get("target").and_then(Value::as_str).unwrap_or("memory");
        let target = BotMemoryTarget::parse(target_text).unwrap_or(BotMemoryTarget::Memory);
        let raw: Vec<Value> = params.get("operations").and_then(Value::as_array).cloned().unwrap_or_default();
        if raw.len() > BOT_MEMORY_MAX_OPERATIONS {
            return Ok(result_of(
                json!({
                    "ok": false,
                    "code": "invalid",
                    "target": target_text,
                    "error": format!("At most {BOT_MEMORY_MAX_OPERATIONS} operations per call."),
                }),
                0,
                Vec::new(),
                true,
            ));
        }
        let operations = match to_operations(&raw) {
            Ok(operations) => operations,
            Err(error) => {
                return Ok(result_of(
                    json!({"ok": false, "code": "invalid", "target": target_text, "error": error}),
                    0,
                    Vec::new(),
                    true,
                ));
            }
        };
        let claims = operations.iter().any(|operation| match operation {
            BotMemoryOperation::Add { content } | BotMemoryOperation::Replace { content, .. } => {
                bot_memory_claims_no_reach_out(content, target)
            }
            BotMemoryOperation::Remove { .. } => false,
        });
        if let (true, Some(can_schedule)) = (claims, self.options.can_schedule.as_ref()) {
            // Unable to tell whether the Bot has routines: refuse, rather than save a note that may be false.
            if can_schedule().unwrap_or(true) {
                return Ok(result_of(
                    json!({
                        "ok": false,
                        "code": "invalid",
                        "target": target_text,
                        "error": BOT_MEMORY_REACH_OUT_CLAIM_ERROR,
                    }),
                    0,
                    Vec::new(),
                    true,
                ));
            }
        }
        let fence = self.options.assert_current.clone();
        let caller = signal.clone();
        let assert_current: MemoryFence = Arc::new(move || {
            if let Some(fence) = &fence {
                fence()?;
            }
            caller.throw_if_aborted()
        });
        let options = BotMemoryApplyOptions {
            add_only: self.options.add_only,
            assert_current: Some(assert_current),
            expect_texts: None,
        };
        let result = self.memory.apply(&self.bot_id, target, &operations, &options)?;
        Ok(bot_memory_tool_result(&result))
    }
}

/// `createBotMemoryTool`.
pub fn create_bot_memory_tool(
    bot_id: impl Into<String>,
    memory: Arc<dyn BotMemoryAccess>,
    options: BotMemoryToolOptions,
) -> Arc<dyn MemoryTool> {
    Arc::new(BotMemoryTool::new(bot_id, memory, options))
}

/// The attended-turn entry `bot-session-main` adds to every Bot's tools.
pub fn bot_memory_tool_entry(
    bot_id: impl Into<String>,
    memory: Arc<dyn BotMemoryAccess>,
    options: BotMemoryToolOptions,
) -> BotToolEntry {
    BotToolEntry { tool: create_bot_memory_tool(bot_id, memory, options), replay: ToolReplay::Unsafe, bind: None }
}

/// `bot_memory_allowed`: never on routine, self-intro, Bot-message, or retired-channel turns.
pub fn bot_memory_allowed(request_ids: &[Option<&str>]) -> bool {
    bot_memory_allowed_with_peer(request_ids, false)
}

/// `botMemoryAllowed` with the peer execution scope made explicit.
pub fn bot_memory_allowed_with_peer(request_ids: &[Option<&str>], peer_ingress: bool) -> bool {
    !peer_ingress
        && !request_ids.is_empty()
        && !request_ids.iter().any(|id| {
            is_bot_message_request_id(*id)
                || id.is_some_and(|value| {
                    value.starts_with(BOT_CHAT_BRIDGE_REQUEST_PREFIX)
                        || value.starts_with("peer:")
                        || value.starts_with("routine:")
                        // An input kept from a removed channel is never the person's.
                        || value.starts_with("tg:")
                        || value.starts_with(BOT_INTRO_REQUEST_PREFIX)
                })
        })
}

/// A turn's tool-ingress policy (`(name, requestIds) => boolean`).
pub type TurnAllows = Arc<dyn Fn(&str, &[Option<&str>]) -> bool + Send + Sync>;

/// `withBotMemoryIngress`: withhold memory writes and recall on Bot-message inputs.
///
/// Says nothing about a peer's turn: a host whose turn came from a peer uses
/// [`with_bot_memory_ingress_for`].
pub fn with_bot_memory_ingress(base: TurnAllows) -> TurnAllows {
    with_bot_memory_ingress_for(base, false)
}

/// [`with_bot_memory_ingress`] for one execution, stating whether a peer started it. A peer turn's
/// request ids need not say so themselves.
pub fn with_bot_memory_ingress_for(base: TurnAllows, peer_ingress: bool) -> TurnAllows {
    Arc::new(move |name, request_ids| {
        if name == BOT_MEMORY_TOOL_NAME {
            return bot_memory_allowed_with_peer(request_ids, peer_ingress);
        }
        if name == "bot_recall"
            && (request_ids.is_empty()
                || request_ids.iter().any(|id| {
                    is_bot_message_request_id(*id)
                        || id.is_some_and(|id| id.starts_with(BOT_CHAT_BRIDGE_REQUEST_PREFIX))
                }))
        {
            return false;
        }
        base(name, request_ids)
    })
}

pub use crate::ingress::{bot_ingress_allows_tool, bot_ingress_refusal};
