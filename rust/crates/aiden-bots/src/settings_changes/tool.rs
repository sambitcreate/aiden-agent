//! The Bot's `update_bot` tool (`main/services/bot-settings-changes/tool.ts`).

use serde_json::{Value, json};

use super::service::{AppendSettingsEntry, BotSettingsChangeContext, BotSettingsChangeService};
use crate::ingress::bot_run_started_by_owner;
pub use crate::ingress::{bot_history_tool_taints, bot_ingress_allows_tool, bot_intro_request_id};
use crate::memory::transcript::ToolDeclaration;
use crate::types::{BotAvatarColor, BotAvatarShape, UPDATE_BOT_TOOL_NAME};

/// `updateBotOwnerStarted`: whether the person alone started the calling run. Both the run's execution
/// scope and the call's own run inputs (when known) must say so.
pub fn update_bot_owner_started<S: AsRef<str>>(
    scope_request_ids: Option<&[Option<S>]>,
    run_request_ids: Option<&[Option<S>]>,
) -> bool {
    bot_run_started_by_owner(scope_request_ids)
        && (run_request_ids.is_none() || bot_run_started_by_owner(run_request_ids))
}

/// The declaration the model reads.
pub fn update_bot_tool_declaration() -> ToolDeclaration {
    use BotAvatarColor as C;
    use BotAvatarShape as S;
    let literals = |names: &[&str]| -> Value {
        json!({ "anyOf": names.iter().map(|name| json!({ "type": "string", "const": name })).collect::<Vec<_>>() })
    };
    let colors = [
        C::Lilac,
        C::Sky,
        C::Mint,
        C::Sun,
        C::Periwinkle,
        C::Coral,
        C::Peach,
        C::Aqua,
        C::Rose,
        C::Lime,
        C::Plum,
        C::Graphite,
    ]
    .map(C::as_str);
    let shapes = [S::Wisp, S::Orb, S::Drop, S::Hex, S::Cloud, S::Peak, S::Squircle, S::Capsule].map(S::as_str);
    ToolDeclaration {
        name: UPDATE_BOT_TOOL_NAME.to_owned(),
        description: [
            "Read or change your own settings. Call with no fields to read them, with the models you can switch to.",
            "Change a setting only when the person asked for it in this chat, or when you have no job yet and the person just told you what to do (then write yourself a short description and first instructions).",
            "You can change: name, description, look (color, shape), instructions, dailyCheckIns, notifications (perDay, quietHours), model (only one of the connected models this tool lists), computer (\"shared\", \"new\", or { kind: \"shared\" | \"existing\" | \"new\", ... } for a Linux Bot computer), and schedules (true to request enabling Schedules for this Bot).",
            "You can't change access, tools, connections, other Bots, Bot messaging, Mac Computer Use (computerMode), approvals, hooks or spending: the person changes those in your settings.",
            "The change waits on a card for the person to apply when they didn't start this run, when this chat has read content from outside it (a page, a search, an app's data), when it requests or switches a Linux computer, when it asks to enable schedules, or when it turns daily check-ins on or raises notifications a day.",
        ]
        .join(" "),
        parameters: json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "description": { "type": "string" },
                "look": {
                    "type": "object",
                    "properties": { "color": literals(&colors), "shape": literals(&shapes) },
                    "additionalProperties": false,
                },
                "instructions": { "type": "string" },
                "dailyCheckIns": { "type": "boolean" },
                "notifications": {
                    "type": "object",
                    "properties": {
                        "perDay": { "type": "integer", "minimum": 0, "maximum": 20 },
                        "quietHours": {
                            "type": "object",
                            "properties": {
                                "enabled": { "type": "boolean" },
                                "start": { "type": "string" },
                                "end": { "type": "string" },
                            },
                            "additionalProperties": false,
                        },
                    },
                    "additionalProperties": false,
                },
                "model": {
                    "type": "object",
                    "required": ["providerId", "modelId"],
                    "properties": { "providerId": { "type": "string" }, "modelId": { "type": "string" } },
                    "additionalProperties": false,
                },
                "computer": { "anyOf": [
                    { "type": "string", "const": "shared" },
                    { "type": "string", "const": "new" },
                    {
                        "type": "object",
                        "required": ["kind"],
                        "properties": { "kind": { "type": "string", "const": "shared" } },
                        "additionalProperties": false,
                    },
                    {
                        "type": "object",
                        "required": ["kind", "computerId"],
                        "properties": {
                            "kind": { "type": "string", "const": "existing" },
                            "computerId": { "type": "string" },
                        },
                        "additionalProperties": false,
                    },
                    {
                        "type": "object",
                        "required": ["kind"],
                        "properties": { "kind": { "type": "string", "const": "new" }, "name": { "type": "string" } },
                        "additionalProperties": false,
                    },
                ] },
                "schedules": {
                    "type": "boolean",
                    "description": "Set to true to show the person a one-tap card to enable Schedules for this Bot.",
                },
            },
            "additionalProperties": false,
        }),
    }
}

/// One committed transcript entry, as far as taint needs it.
#[derive(Debug, Clone)]
pub struct UpdateBotToolEntry {
    /// The tool each `toolResult` message of the entry came from.
    pub tool_result_names: Vec<String>,
    /// Whether the entry is an input the person alone did not write: another Bot, a peer, an event.
    pub outside_input: bool,
}

/// The calling conversation.
pub struct UpdateBotToolCall<'a> {
    /// The conversation's committed entries. One that can't be read counts as having read outside content.
    pub entries: &'a dyn Fn() -> Result<Vec<UpdateBotToolEntry>, String>,
    /// Whether the call was cancelled.
    pub cancelled: &'a dyn Fn() -> bool,
    /// Adds an entry to the conversation.
    pub append_entry: AppendSettingsEntry<'a>,
}

/// `updateBotReadOutside`.
pub fn update_bot_read_outside(call: &UpdateBotToolCall<'_>) -> bool {
    (call.entries)().map_or(true, |entries| {
        entries.iter().any(|entry| {
            entry.outside_input || entry.tool_result_names.iter().any(|name| bot_history_tool_taints(name))
        })
    })
}

/// What the tool needs.
pub struct UpdateBotToolDeps<'a> {
    /// The service.
    pub service: &'a BotSettingsChangeService,
    /// Whether the person alone started the calling run. Errors refuse the call.
    pub owner_started: &'a dyn Fn() -> Result<bool, String>,
}

/// `updateBotCandidate`. A change applies once, so an interrupted call must never be replayed.
pub struct UpdateBotTool<'a> {
    bot_id: String,
    deps: UpdateBotToolDeps<'a>,
}

impl<'a> UpdateBotTool<'a> {
    /// One Bot's tool.
    pub fn new(bot_id: impl Into<String>, deps: UpdateBotToolDeps<'a>) -> Self {
        Self { bot_id: bot_id.into(), deps }
    }

    /// Runs one call; refused without its calling conversation.
    pub fn execute(&self, call: Option<&UpdateBotToolCall<'_>>, input: &Value) -> Result<String, String> {
        let call = call.ok_or("update_bot needs its calling Bot conversation.")?;
        let owner = (self.deps.owner_started)()?;
        let read_outside = owner && update_bot_read_outside(call);
        if (call.cancelled)() {
            return Err("This operation was aborted".to_owned());
        }
        let context = BotSettingsChangeContext { owner, read_outside, append: Some(call.append_entry) };
        self.deps.service.call(&self.bot_id, input, &context).map_err(|error| error.to_string())
    }
}
