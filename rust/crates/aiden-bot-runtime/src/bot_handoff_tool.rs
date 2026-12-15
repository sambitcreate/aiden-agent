//! The durable `hand_off` tool for Bot turns (`main/services/bot-runtime/bot-handoff-tool.ts`).

use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_agent_core::validate::validate_tool_arguments;
use aiden_json::Object;
use serde_json::{Value, json};
use url::Url;

use crate::bot_handoffs::BotHandoffs;
use crate::contracts::{
    BOT_HANDOFF_ACTION_MAX_CHARS, BOT_HANDOFF_MEMO, BOT_HANDOFF_TOOL_NAME, BOT_HANDOFF_URL_MAX_CHARS,
    BOT_HANDOFF_WHY_MAX_CHARS, BotHandoffKind, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl, handoff_done_text,
    handoff_skipped_text, is_bot_handoff_open_url, is_bounded_bot_text, normalize_bot_handoff_action,
    without_bot_handoff_controls,
};
use crate::error::{BotError, BotResult, random_uuid};
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, details_result, to_aiden};

const DESCRIPTION: &str = "Hand one step of the task to the person when you must not or cannot do it yourself: entering a password or \
    2FA code, changing account security, a payment, a CAPTCHA, a legal sign-off, or anything your rules hand to \
    them. `action` is the step as a short imperative (\"Enter the 2FA code for your bank\"); `why` says in a \
    sentence why it needs them; `open.url` is an https page that helps them do it. The app shows a card: the person \
    takes control, then answers I'm done or Skip, and their answer comes back as this tool's result: wait for it, then check the result before you \
    continue. Never ask for passwords or codes in the chat.";

/// Where this Bot can hand a step over in its own browser or on its own computer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BotHandoffTargets {
    /// The Bot's browser.
    pub browser: bool,
    /// The Bot's computer.
    pub computer: bool,
}

/// The tool's description, with `where` explained only for what the Bot has.
pub fn bot_handoff_description(targets: BotHandoffTargets) -> String {
    let mut where_parts: Vec<&str> = Vec::new();
    if targets.browser {
        where_parts.push("where: \"browser\" for a page in your browser");
    }
    if targets.computer {
        where_parts.push("where: \"computer\" for a step on your own computer");
    }
    if where_parts.is_empty() {
        return DESCRIPTION.to_owned();
    }
    let noun = aiden_bots::plans::model::local_computer_noun();
    let kind = if targets.browser && targets.computer {
        "browser or computer"
    } else if targets.browser {
        "browser"
    } else {
        "computer"
    };
    format!(
        "{DESCRIPTION} When the step is in your own {kind}, pass {} (with `open.url` for the page): the person does it there, on the {noun} or by finishing on the {noun} from their phone, never in their own browser.",
        where_parts.join(", or ")
    )
}

/// `BotHandoffDeps`.
#[derive(Debug, Clone, Copy, Default)]
pub struct BotHandoffDeps {
    /// Where the step may be, for the description and the check.
    pub targets: BotHandoffTargets,
}

/// A card's `why` as the model wrote it, trimmed and without control or direction marks.
pub fn handoff_why_of(value: Option<&Value>) -> BotResult<Option<String>> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Err(BotError::new("`why` must be text."));
    }
    let Some(raw) = value.as_str() else {
        return Err(BotError::new("`why` must be text."));
    };
    let why = without_bot_handoff_controls(raw).trim().to_owned();
    if !why.is_empty() && !is_bounded_bot_text(&why, BOT_HANDOFF_WHY_MAX_CHARS) {
        return Err(BotError::new(format!("Keep `why` under {BOT_HANDOFF_WHY_MAX_CHARS} characters.")));
    }
    Ok(if why.is_empty() { None } else { Some(why) })
}

#[derive(Debug, Clone)]
struct HandoffParams {
    action: String,
    why: Option<String>,
    open: Option<HandoffOpenUrl>,
    target: Option<BotHandoffTarget>,
}

fn parse_params(params: &Value, targets: BotHandoffTargets) -> BotResult<HandoffParams> {
    let empty = serde_json::Map::new();
    let record = params.as_object().unwrap_or(&empty);
    let Some(action_raw) = record.get("action").and_then(Value::as_str) else {
        return Err(BotError::new("A hand-off needs an action: the step the person should do."));
    };
    let action = normalize_bot_handoff_action(action_raw);
    if action.is_empty() {
        return Err(BotError::new("A hand-off needs an action: the step the person should do."));
    }
    if !is_bounded_bot_text(&action, BOT_HANDOFF_ACTION_MAX_CHARS) {
        return Err(BotError::new(format!("Keep the action under {BOT_HANDOFF_ACTION_MAX_CHARS} characters.")));
    }
    let why = handoff_why_of(record.get("why"))?;
    let open = match record.get("open") {
        None => None,
        Some(open) => {
            let url = open.get("url").and_then(Value::as_str);
            let href = url
                .filter(|url| is_bot_handoff_open_url(url))
                .and_then(|url| Url::parse(url).ok())
                .map(|parsed| parsed.to_string());
            let Some(href) = href.filter(|href| is_bot_handoff_open_url(href)) else {
                return Err(BotError::new(
                    "`open.url` must be an https:// web address without a user name or password.",
                ));
            };
            Some(HandoffOpenUrl { url: href })
        }
    };
    let target = match record.get("where") {
        None => None,
        Some(where_value) => {
            let Some(raw) = where_value.as_str() else {
                return Err(BotError::new("`where` must be \"browser\" or \"computer\"."));
            };
            let target = BotHandoffTarget::parse(raw)
                .ok_or_else(|| BotError::new("`where` must be \"browser\" or \"computer\"."))?;
            let allowed = match target {
                BotHandoffTarget::Browser => targets.browser,
                BotHandoffTarget::Computer => targets.computer,
            };
            if !allowed {
                return Err(BotError::new(if target == BotHandoffTarget::Browser {
                    "You have no browser to hand a step over in."
                } else {
                    "You have no computer to hand a step over on."
                }));
            }
            Some(target)
        }
    };
    Ok(HandoffParams { action, why, open, target })
}

fn parameters(targets: BotHandoffTargets) -> Value {
    let mut properties = serde_json::Map::new();
    properties.insert(
        "action".into(),
        json!({
            "type": "string",
            "minLength": 1,
            "maxLength": BOT_HANDOFF_ACTION_MAX_CHARS,
            "description": "The step for the person, as a short imperative. Shown as the card's title.",
        }),
    );
    properties.insert(
        "why".into(),
        json!({
            "type": "string",
            "maxLength": BOT_HANDOFF_WHY_MAX_CHARS,
            "description": "Why this step needs the person.",
        }),
    );
    properties.insert(
        "open".into(),
        json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "maxLength": BOT_HANDOFF_URL_MAX_CHARS,
                    "description": "An https page the person can open to do the step.",
                }
            },
            "required": ["url"],
            "additionalProperties": false,
        }),
    );
    if targets.browser || targets.computer {
        let mut variants: Vec<&str> = Vec::new();
        if targets.browser {
            variants.push("browser");
        }
        if targets.computer {
            variants.push("computer");
        }
        properties.insert(
            "where".into(),
            json!({
                "type": "string",
                "enum": variants,
                "description": "Set when the step is in your own browser or on your own computer.",
            }),
        );
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": ["action"],
        "additionalProperties": false,
    })
}

fn schema_parameters(targets: BotHandoffTargets) -> aiden_json::Value {
    to_aiden(&parameters(targets))
}

struct SchemaTool {
    name: &'static str,
    label: &'static str,
    description: String,
    parameters: aiden_json::Value,
    message: &'static str,
}

#[async_trait::async_trait]
impl AgentTool for SchemaTool {
    fn name(&self) -> &str {
        self.name
    }
    fn label(&self) -> &str {
        self.label
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(ToolFailure(self.message.to_owned()))
    }
}

struct BoundHandoffTool {
    bot_id: String,
    handoffs: BotHandoffs,
    targets: BotHandoffTargets,
    call: BotToolCall,
    parameters: aiden_json::Value,
    description: String,
}

#[async_trait::async_trait]
impl AgentTool for BoundHandoffTool {
    fn name(&self) -> &str {
        BOT_HANDOFF_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Hand Off"
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let raw = arguments_to_serde(&arguments);
        // Validate against the tool's own schema first, as the harness does.
        validate_tool_arguments(BOT_HANDOFF_TOOL_NAME, &self.parameters, &arguments, None).map_err(ToolFailure)?;
        let params = parse_params(&raw, self.targets).map_err(|error| ToolFailure(error.message().to_owned()))?;
        let memo = self
            .call
            .memo_value(BOT_HANDOFF_MEMO, json!({ "waitId": random_uuid() }))
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
        let wait_id = memo
            .get("waitId")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolFailure("The hand-off wait id is unavailable.".to_owned()))?
            .to_owned();
        let answer = self
            .handoffs
            .request(crate::bot_handoffs::BotHandoffRequest {
                bot_id: self.bot_id.clone(),
                wait_id,
                tool_call_id: if tool_call_id.is_empty() { self.call.call_id.clone() } else { tool_call_id.to_owned() },
                kind: BotHandoffKind::Action,
                action: params.action.clone(),
                why: params.why.clone(),
                open: params.open.clone(),
                origin: None,
                target: params.target,
                source: BotHandoffSource::Tool,
                rule: None,
                browser_target: None,
                signal: Some(self.call.signal.clone()),
            })
            .await
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
        let text = if answer.outcome == crate::contracts::BotHandoffOutcome::Done {
            handoff_done_text(&params.action, answer.note.as_deref())
        } else {
            handoff_skipped_text(&params.action, answer.note.as_deref())
        };
        let mut details = serde_json::Map::new();
        details.insert("kind".into(), json!("action"));
        details.insert("outcome".into(), json!(answer.outcome.as_str()));
        details.insert("action".into(), json!(params.action));
        if let Some(note) = &answer.note {
            details.insert("note".into(), json!(note));
        }
        Ok(details_result(text, Value::Object(details)))
    }
}

/// `botHandoffCandidate`.
pub fn bot_handoff_candidate(bot_id: &str, handoffs: &BotHandoffs, deps: BotHandoffDeps) -> BotToolCandidate {
    let targets = deps.targets;
    let description = bot_handoff_description(targets);
    let parameters = schema_parameters(targets);
    let schema_tool: Arc<dyn AgentTool> = Arc::new(SchemaTool {
        name: BOT_HANDOFF_TOOL_NAME,
        label: "Hand Off",
        description: description.clone(),
        parameters: parameters.clone(),
        message: "A hand-off needs the Bot's conversation.",
    });
    let handoffs = handoffs.clone();
    let bot_id = bot_id.to_owned();
    let bind_description = description.clone();
    BotToolCandidate::bound(schema_tool, Some(BotToolReplay::Safe), move |call| {
        let handoffs = handoffs.clone();
        let parameters = parameters.clone();
        let description = bind_description.clone();
        Arc::new(BoundHandoffTool { bot_id: bot_id.clone(), handoffs, targets, call, parameters, description })
    })
    .interactive()
}
