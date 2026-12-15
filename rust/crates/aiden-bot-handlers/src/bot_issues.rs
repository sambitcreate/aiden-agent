//! IPC handlers for "Needs you" Bot issues (`bots:issues:act`, `bots:issues:list`).
//! Port of `main/handlers/bot-issues.ts`.

use std::sync::Arc;

use aiden_bots::issues::BotIssueActResult;
use aiden_json::{Object, Value, json};
use aiden_shared::bots::issues::{
    BOT_ISSUE_CHANNELS_ACT, BOT_ISSUE_CHANNELS_LIST, BotIssue, BotIssueAction, bot_issue_action_of,
};
use async_trait::async_trait;

use crate::bot_params::parse_bot_id;
use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channel for acting on an issue.
pub const BOT_ISSUES_ACT_CHANNEL: &str = BOT_ISSUE_CHANNELS_ACT;
/// IPC channel for listing a Bot's issues.
pub const BOT_ISSUES_LIST_CHANNEL: &str = BOT_ISSUE_CHANNELS_LIST;

fn exact<'a>(value: &'a Value, keys: &[&str]) -> IpcResult<&'a Object> {
    let Some(fields) = value.as_object() else {
        return Err("Invalid bot issue fields.".to_owned());
    };
    if fields.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err("Invalid bot issue fields.".to_owned());
    }
    Ok(fields)
}

fn issue_id(value: Option<&Value>) -> IpcResult<String> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err("Invalid bot issue id.".to_owned());
    };
    if raw.is_empty()
        || raw.len() > 160
        || !raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err("Invalid bot issue id.".to_owned());
    }
    Ok(raw.to_owned())
}

/// Parsed input for `bots:issues:act`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotIssueActInput {
    pub bot_id: String,
    pub issue_id: String,
    pub action: BotIssueAction,
}

/// `parseBotIssueAct`.
pub fn parse_bot_issue_act(input: &Value) -> IpcResult<BotIssueActInput> {
    let fields = exact(input, &["botId", "issueId", "action"])?;
    let action = fields
        .get("action")
        .and_then(|v| bot_issue_action_of(v, true))
        .ok_or_else(|| "Invalid bot issue action.".to_owned())?;
    Ok(BotIssueActInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        issue_id: issue_id(fields.get("issueId"))?,
        action,
    })
}

/// Parsed input for `bots:issues:list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotIssueListInput {
    pub bot_id: String,
    pub open: Option<bool>,
}

/// `parseBotIssueList`.
pub fn parse_bot_issue_list(input: &Value) -> IpcResult<BotIssueListInput> {
    let fields = exact(input, &["botId", "open"])?;
    let open = match fields.get("open") {
        None => None,
        Some(raw) => Some(raw.as_bool().ok_or_else(|| "Invalid bot issue filter.".to_owned())?),
    };
    Ok(BotIssueListInput { bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?, open })
}

/// Host port over `BotIssueService` for `register_bot_issue_handlers`.
#[async_trait]
pub trait BotIssueHandlerPort: Send + Sync {
    async fn act(&self, bot_id: &str, issue_id: &str, action: BotIssueAction) -> IpcResult<BotIssueActResult>;
    async fn list(&self, bot_id: &str, open: Option<bool>) -> IpcResult<Vec<BotIssue>>;
}

/// Project a `BotIssue` into its wire JSON value (never leaking private store access fields).
pub fn bot_issue_to_value(issue: &BotIssue) -> Value {
    let mut obj = Object::new();
    obj.insert("id".to_owned(), Value::from(issue.id.clone()));
    obj.insert("botId".to_owned(), Value::from(issue.bot_id.clone()));
    obj.insert("kind".to_owned(), Value::from(issue.kind.as_str()));
    obj.insert("dedupeKey".to_owned(), Value::from(issue.dedupe_key.clone()));
    obj.insert("title".to_owned(), Value::from(issue.title.clone()));
    obj.insert("body".to_owned(), Value::from(issue.body.clone()));
    if let Some(routine_id) = &issue.routine_id {
        obj.insert("routineId".to_owned(), Value::from(routine_id.clone()));
    }
    obj.insert("actions".to_owned(), Value::Array(issue.actions.iter().map(BotIssueAction::to_value).collect()));
    obj.insert("createdAt".to_owned(), json!(issue.created_at));
    if let Some(resolved_at) = issue.resolved_at {
        obj.insert("resolvedAt".to_owned(), json!(resolved_at));
    }
    if let Some(resolution) = issue.resolution {
        obj.insert("resolution".to_owned(), Value::from(resolution.as_str()));
    }
    Value::Object(obj)
}

/// Register `bots:issues:act` and `bots:issues:list`.
pub fn register_bot_issue_handlers<R: HandlerRegistrar>(registrar: &mut R, port: Arc<dyn BotIssueHandlerPort>) {
    let act_port = port.clone();
    registrar.register(
        BOT_ISSUES_ACT_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = act_port.clone();
            Box::pin(async move {
                let parsed = parse_bot_issue_act(&input)?;
                let outcome = port.act(&parsed.bot_id, &parsed.issue_id, parsed.action).await?;
                match outcome {
                    BotIssueActResult::Done => Ok(json!({ "result": "done" })),
                    BotIssueActResult::NotOpen => Ok(json!({ "result": "not_open" })),
                    BotIssueActResult::Invalid => Err("That action doesn\u{2019}t fit this issue.".to_owned()),
                }
            })
        }),
    );

    registrar.register(
        BOT_ISSUES_LIST_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = port.clone();
            Box::pin(async move {
                let parsed = parse_bot_issue_list(&input)?;
                let issues = port.list(&parsed.bot_id, parsed.open).await?;
                Ok(Value::Array(issues.iter().map(bot_issue_to_value).collect()))
            })
        }),
    );
}
