//! The `message_bot` tool: `main/services/bot-messages/tool.ts`.

use std::sync::Arc;

use aiden_core::{IdSource, RandomIds};
use aiden_json::{Object, Value};

use super::courier::{BotMessagePost, BotMessagePostResult};
use super::roster::BotRosterEntry;
use super::shared::{BOT_MESSAGE_LIMITS, BOT_MESSAGE_TOOL_NAME, BotMessageCancel, utf16_slice};

/// `BOT_MESSAGE_MEMO`.
pub const BOT_MESSAGE_MEMO: &str = "aiden.bot-message";

/// `MESSAGE_BOT_DESCRIPTION`.
pub const MESSAGE_BOT_DESCRIPTION: &str = "Send one of the person's other Bots a message. It answers later, as a new message in this chat.\nCall with action \"list\" first to see which Bots accept messages and what each is for, then send to one by id.\nWrite your own message; don't paste the person's words. Message only the one Bot that can help, unless the person asks for more. Finish your turn after sending.";

/// The tool's label.
pub const MESSAGE_BOT_LABEL: &str = "Message a Bot";

/// The courier post port.
pub type MessageBotPostFn = Arc<dyn Fn(BotMessagePost) -> BotMessagePostResult + Send + Sync>;
/// The roster port.
pub type MessageBotRosterFn = Arc<dyn Fn() -> Result<Vec<BotRosterEntry>, String> + Send + Sync>;
/// Idempotent memo of a durable tool call's identity.
pub type MessageBotMemoFn = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;
/// The calling run's request ids.
pub type MessageBotRunRequestIdsFn = Arc<dyn Fn() -> Result<Vec<Option<String>>, String> + Send + Sync>;

/// `MessageBotToolDeps`.
#[derive(Clone)]
pub struct MessageBotToolDeps {
    /// The courier's `post`.
    pub post: MessageBotPostFn,
    /// The roster (`botMessageRoster`).
    pub roster: MessageBotRosterFn,
    /// Ids for new delivery ids; defaults to random UUID v4.
    pub ids: Option<Arc<dyn IdSource>>,
}

impl MessageBotToolDeps {
    /// Deps with random delivery ids.
    pub fn new(post: MessageBotPostFn, roster: MessageBotRosterFn) -> Self {
        Self { post, roster, ids: None }
    }

    fn delivery_id(&self) -> String {
        match &self.ids {
            Some(ids) => ids.uuid(),
            None => RandomIds.uuid(),
        }
    }
}

/// `BotToolCall`: the durable call identity the bound tool executes under.
#[derive(Clone)]
pub struct MessageBotToolCall {
    /// Idempotent memo of the delivery id and task id.
    pub memo: MessageBotMemoFn,
    /// The request ids of the inputs the calling run serves.
    pub run_request_ids: MessageBotRunRequestIdsFn,
    /// The turn's cancellation.
    pub signal: Option<BotMessageCancel>,
    /// The host-owned durable task, when any.
    pub task_id: Option<String>,
}

/// One text content item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageBotContent {
    /// Always `text`.
    pub kind: &'static str,
    /// The text.
    pub text: String,
}

/// The tool's result (`AgentToolResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct MessageBotToolResult {
    /// Content items.
    pub content: Vec<MessageBotContent>,
    /// Structured details.
    pub details: Value,
    /// Whether the call failed.
    pub is_error: bool,
}

impl MessageBotToolResult {
    /// The first content item's text.
    pub fn text(&self) -> Option<&str> {
        self.content.first().map(|content| content.text.as_str())
    }
}

/// A peer row the `list` action returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageBotPeer {
    /// Bot id.
    pub id: String,
    /// Bot name.
    pub name: String,
    /// Purpose, at most 80 UTF-16 units.
    pub purpose: String,
}

fn peer_value(peer: &MessageBotPeer) -> Value {
    let mut object = Object::new();
    object.insert("id", Value::from(peer.id.as_str()));
    object.insert("name", Value::from(peer.name.as_str()));
    object.insert("purpose", Value::from(peer.purpose.as_str()));
    Value::Object(object)
}

fn refusal_value(result: &BotMessagePostResult) -> Value {
    let mut object = Object::new();
    object.insert("status", Value::from("refused"));
    match result {
        BotMessagePostResult::Refused { code, message, retry_after, bots } => {
            object.insert("code", Value::from(code.as_str()));
            object.insert("message", Value::from(message.as_str()));
            if let Some(retry_after) = retry_after {
                object.insert("retryAfter", Value::from(*retry_after));
            }
            if let Some(bots) = bots {
                object.insert("bots", Value::Array(bots.iter().map(|bot| Value::from(bot.as_str())).collect()));
            }
        }
        BotMessagePostResult::Sent { .. } => {}
    }
    Value::Object(object)
}

/// `messageBotPeers`: the Bots `botId` may message now, as `list` returns them.
pub fn message_bot_peers(
    bot_id: &str,
    roster: &(dyn Fn() -> Result<Vec<BotRosterEntry>, String> + Send + Sync),
) -> Result<Vec<MessageBotPeer>, String> {
    Ok(roster()?
        .into_iter()
        .filter(|entry| entry.id != bot_id && entry.accepts_messages)
        .take(BOT_MESSAGE_LIMITS.roster_size)
        .map(|entry| MessageBotPeer { id: entry.id, name: entry.name, purpose: utf16_slice(&entry.purpose, 80) })
        .collect())
}

/// The tool declaration (`parameters`).
pub fn message_bot_parameters() -> Value {
    let mut action_union = Vec::new();
    for literal in ["send", "list"] {
        let mut option = Object::new();
        option.insert("type", Value::from("string"));
        option.insert("const", Value::from(literal));
        action_union.push(Value::Object(option));
    }
    let mut action = Object::new();
    action.insert("anyOf", Value::Array(action_union));
    action.insert(
        "description",
        Value::from("\"list\" returns the Bots you can message; \"send\" (the default) sends one a message."),
    );
    let mut bot = Object::new();
    bot.insert("type", Value::from("string"));
    bot.insert("minLength", Value::from(1));
    bot.insert("description", Value::from("The Bot's id or name, from the list."));
    let mut message = Object::new();
    message.insert("type", Value::from("string"));
    message.insert("minLength", Value::from(1));
    message.insert("maxLength", Value::from(i64::try_from(BOT_MESSAGE_LIMITS.message_chars).unwrap_or(4000)));
    let mut properties = Object::new();
    properties.insert("action", Value::Object(action));
    properties.insert("bot", Value::Object(bot));
    properties.insert("message", Value::Object(message));
    let mut parameters = Object::new();
    parameters.insert("type", Value::from("object"));
    parameters.insert("properties", Value::Object(properties));
    parameters.insert("additionalProperties", Value::Bool(false));
    Value::Object(parameters)
}

/// `createMessageBotTool`.
#[derive(Clone)]
pub struct MessageBotTool {
    bot_id: String,
    deps: MessageBotToolDeps,
    call: Option<MessageBotToolCall>,
}

impl MessageBotTool {
    /// A declaration, optionally bound to one durable call.
    pub fn new(bot_id: impl Into<String>, deps: MessageBotToolDeps, call: Option<MessageBotToolCall>) -> Self {
        Self { bot_id: bot_id.into(), deps, call }
    }

    /// `BOT_MESSAGE_TOOL_NAME`.
    pub fn name(&self) -> &'static str {
        BOT_MESSAGE_TOOL_NAME
    }

    /// The tool label.
    pub fn label(&self) -> &'static str {
        MESSAGE_BOT_LABEL
    }

    /// `MESSAGE_BOT_DESCRIPTION`.
    pub fn description(&self) -> &'static str {
        MESSAGE_BOT_DESCRIPTION
    }

    /// The fixed declaration.
    pub fn parameters(&self) -> Value {
        message_bot_parameters()
    }

    /// The declaration as the parity test compares it.
    pub fn declaration(&self) -> Value {
        let mut object = Object::new();
        object.insert("name", Value::from(self.name()));
        object.insert("description", Value::from(self.description()));
        object.insert("parameters", self.parameters());
        Value::Object(object)
    }

    /// Whether the declaration reads availability (never).
    pub fn roster_entries(&self) -> Result<Vec<BotRosterEntry>, String> {
        (self.deps.roster)()
    }

    /// `execute`.
    pub fn execute(&self, args: &Value) -> Result<MessageBotToolResult, String> {
        let action = args.get("action").and_then(Value::as_str);
        if action == Some("list") {
            let peers = message_bot_peers(&self.bot_id, self.deps.roster.as_ref())?;
            let mut details = Object::new();
            details.insert("status", Value::from("listed"));
            details.insert("bots", Value::Array(peers.iter().map(peer_value).collect()));
            let details = Value::Object(details);
            let mut text = aiden_json::to_string(&details);
            if peers.is_empty() {
                text.push_str("\nNo other Bot accepts messages right now.");
            }
            return Ok(MessageBotToolResult {
                content: vec![MessageBotContent { kind: "text", text }],
                details,
                is_error: false,
            });
        }
        let bot = args.get("bot").and_then(Value::as_str).filter(|value| !value.is_empty());
        let message = args.get("message").and_then(Value::as_str).filter(|value| !value.is_empty());
        let (Some(bot), Some(message)) = (bot, message) else {
            return Err(
                "Sending needs both \"bot\" and \"message\". Call with action \"list\" to see the Bots.".to_owned()
            );
        };
        let Some(call) = &self.call else {
            return Err("The owning Bot run is unavailable.".to_owned());
        };
        let mut candidate = Object::new();
        candidate.insert("deliveryId", Value::from(self.deps.delivery_id().as_str()));
        if let Some(task_id) = &call.task_id {
            candidate.insert("taskId", Value::from(task_id.as_str()));
        }
        let memo = (call.memo)(BOT_MESSAGE_MEMO, &Value::Object(candidate))?;
        let delivery_id = memo
            .get("deliveryId")
            .and_then(Value::as_str)
            .ok_or_else(|| "The Bot message delivery identity is unavailable.".to_owned())?
            .to_owned();
        let task_id = memo.get("taskId").and_then(Value::as_str).map(str::to_owned);
        let run_request_ids = (call.run_request_ids)()?;
        let mut input = BotMessagePost::new(self.bot_id.clone(), bot, message, delivery_id);
        input.task_id = task_id;
        input.run_request_ids = run_request_ids;
        input.signal = call.signal.clone();
        let result = (self.deps.post)(input);
        let details = match &result {
            BotMessagePostResult::Sent { delivery_id, to } => {
                let mut details = Object::new();
                details.insert("status", Value::from("sent"));
                details.insert("deliveryId", Value::from(delivery_id.as_str()));
                details.insert("to", Value::from(to.name.as_str()));
                Value::Object(details)
            }
            BotMessagePostResult::Refused { .. } => refusal_value(&result),
        };
        let text = match &result {
            BotMessagePostResult::Sent { to, .. } => format!(
                "{}\nSent. {} will reply later in this chat. Finish your turn now; don't wait or check.",
                aiden_json::to_string(&details),
                to.name
            ),
            BotMessagePostResult::Refused { .. } => aiden_json::to_string(&details),
        };
        Ok(MessageBotToolResult {
            content: vec![MessageBotContent { kind: "text", text }],
            details,
            is_error: matches!(result, BotMessagePostResult::Refused { .. }),
        })
    }
}

/// `BotToolCandidate`.
#[derive(Clone)]
pub struct BotMessageToolCandidate {
    /// The declaration.
    pub tool: MessageBotTool,
    /// `safe` for the Bot message tool.
    pub replay: BotMessageToolReplay,
    /// Bind the declaration to one durable call.
    pub bind: Arc<dyn Fn(MessageBotToolCall) -> MessageBotTool + Send + Sync>,
}

/// `ToolReplay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotMessageToolReplay {
    /// The call may replay without repeating its effect.
    Safe,
    /// The call is never replayed.
    Unsafe,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peers(ids: &[&str]) -> Vec<BotRosterEntry> {
        ids.iter()
            .map(|id| BotRosterEntry {
                id: (*id).to_owned(),
                name: format!("Bot {id}"),
                purpose: "helper".to_owned(),
                accepts_messages: true,
                sends_messages: true,
                unavailable: None,
            })
            .collect()
    }

    #[test]
    fn the_declaration_is_fixed_and_list_filters_peers() {
        let roster = peers(&["A", "B", "C"]);
        let deps = MessageBotToolDeps::new(
            Arc::new(|_input| BotMessagePostResult::Sent {
                delivery_id: "d".to_owned(),
                to: crate::messages::courier::BotMessageTarget { id: "B".to_owned(), name: "Bot B".to_owned() },
            }),
            Arc::new(move || Ok(roster.clone())),
        );
        let tool = MessageBotTool::new("A", deps, None);
        assert!(!aiden_json::to_string(&tool.declaration()).contains("Bot B"));
        let listed = tool.execute(&aiden_json::json!({"action": "list"})).expect("list");
        assert_eq!(listed.details.get("status").and_then(Value::as_str), Some("listed"));
        let bots = listed.details.get("bots").and_then(Value::as_array).expect("bots");
        assert_eq!(bots.len(), 2);
    }
}
