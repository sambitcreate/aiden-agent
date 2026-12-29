//! The durable `sign_in` tool for Bot turns (`main/services/bot-runtime/bot-sign-in-tool.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_agent_core::validate::validate_tool_arguments;
use aiden_json::Object;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;
use url::Url;

use crate::bot_handoff_tool::handoff_why_of;
use crate::bot_handoffs::BotHandoffs;
use crate::contracts::{
    BOT_HANDOFF_ACTION_MAX_CHARS, BOT_HANDOFF_WHY_MAX_CHARS, BOT_SIGN_IN_MEMO, BOT_SIGN_IN_SITE_MAX_CHARS,
    BOT_SIGN_IN_TOOL_NAME, BotHandoffKind, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl, handoff_skipped_text,
    sign_in_done_text,
};
use crate::error::{BotError, BotResult, random_uuid};
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, details_result, to_aiden};

const ACTION_PREFIX: &str = "Sign in to ";

const DESCRIPTION: &str = "Ask the person to sign in to one website for you, in your own browser, when a site you need asks for an \
    account. `site` is the site's name or https address (\"github.com\"); `why` says in a sentence why you need \
    it. The app shows a card: the person takes control and signs in in a new tab of your browser, which you can't \
    see or use until they finish, then answers I'm done or Skip. Their answer comes back as this tool's result: wait for it. \
    You never see or type their password, so never ask for it in the chat. Afterwards your browser has their \
    sign-in: call `browser` to find the tab they used, and check with browser_snapshot.";

const COMPUTER_DESCRIPTION: &str = "Ask the person to sign in to one website for you on your own computer, when a site you need there asks for an \
    account. `site` is the site's name or https address (\"github.com\"); `why` says in a sentence why you need \
    it. The app shows a card: the person takes control of your computer, signs in in Chromium there, then answers \
    I'm done or Skip. You can't see or use the computer until they give it back. Their answer comes back as this \
    tool's result: wait for it. You never see or type their password, so never ask for it in the chat. Afterwards \
    take a fresh computer capture to check.";

const BOTH_NOTE: &str = " To sign in on your own computer instead (for an app or site you use there), pass where: \"computer\": the \
    person signs in in Chromium on it, then gives it back; take a fresh computer capture to check.";

const SIGN_IN_ORIGIN_ERROR: &str = "Use an https site name like github.com.";
const MAX_SITE_LENGTH: usize = 2_048;

static HOST_AND_PORT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[^/?#:@]+:\d+(?:[/?#]|$)").ok());
static SCHEME_PREFIX: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[a-z][a-z\d+.-]*:").ok());
static IPV4: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\d{1,3}(?:\.\d{1,3}){3}$").ok());

/// `normalizeSignInOrigin`.
pub fn normalize_sign_in_origin(site: &str) -> BotResult<String> {
    let refuse = || BotError::new(SIGN_IN_ORIGIN_ERROR);
    let input = site.trim();
    if input.is_empty() || input.chars().count() > MAX_SITE_LENGTH {
        return Err(refuse());
    }
    let looks_like_host_and_port = HOST_AND_PORT.as_ref().is_some_and(|pattern| pattern.is_match(input));
    let explicit = input.contains("://")
        || (SCHEME_PREFIX.as_ref().is_some_and(|pattern| pattern.is_match(input)) && !looks_like_host_and_port);
    let candidate = if explicit { input.to_owned() } else { format!("https://{input}") };
    let Ok(url) = Url::parse(&candidate) else {
        return Err(refuse());
    };
    if url.scheme() != "https" {
        return Err(refuse());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse());
    }
    if url.port().is_some() {
        return Err(refuse());
    }
    let raw_host = url.host_str().unwrap_or("").to_lowercase();
    let host = raw_host.strip_suffix('.').unwrap_or(&raw_host);
    if host.is_empty() || host.starts_with('[') || host.contains(':') {
        return Err(refuse());
    }
    if IPV4.as_ref().is_some_and(|pattern| pattern.is_match(host)) {
        return Err(refuse());
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(refuse());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if !host.contains('.') || labels.iter().any(|label| label.is_empty()) {
        return Err(refuse());
    }
    Ok(format!("https://{host}"))
}

/// Where this Bot can have the person sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotSignInTargets {
    /// The Browser is in the Bot's access.
    pub browser: bool,
    /// Bot computers are available with the computer in its access.
    pub computer: bool,
}

impl Default for BotSignInTargets {
    fn default() -> Self {
        Self { browser: true, computer: false }
    }
}

/// `botSignInDescription`.
pub fn bot_sign_in_description(targets: BotSignInTargets) -> String {
    if !targets.browser && targets.computer {
        return COMPUTER_DESCRIPTION.to_owned();
    }
    if targets.computer { format!("{DESCRIPTION}{BOTH_NOTE}") } else { DESCRIPTION.to_owned() }
}

/// Async Bot-name lookup.
pub type SignInBotName = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;
/// Async boolean capability lookup.
pub type SignInBoolLookup = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// `BotSignInDeps`.
#[derive(Clone, Default)]
pub struct BotSignInDeps {
    /// The Bot's name.
    pub bot_name: Option<SignInBotName>,
    /// Whether the Bot has a computer to sign in on.
    pub has_computer: Option<SignInBoolLookup>,
    /// Whether the Browser is in the Bot's access.
    pub has_browser: Option<SignInBoolLookup>,
    /// Where the Bot can sign in this turn, for the description.
    pub targets: BotSignInTargets,
}

#[derive(Debug, Clone)]
struct SignInParams {
    origin: String,
    host: String,
    why: Option<String>,
    target: Option<BotHandoffTarget>,
}

fn parse_params(params: &Value) -> BotResult<SignInParams> {
    let empty = serde_json::Map::new();
    let record = params.as_object().unwrap_or(&empty);
    let Some(site) = record.get("site").and_then(Value::as_str) else {
        return Err(BotError::new("A sign-in needs a site: the name of the website, like github.com."));
    };
    let trimmed = site.trim();
    if trimmed.is_empty() {
        return Err(BotError::new("A sign-in needs a site: the name of the website, like github.com."));
    }
    if trimmed.chars().count() > BOT_SIGN_IN_SITE_MAX_CHARS {
        return Err(BotError::new(format!(
            "Name the site, like github.com, in under {BOT_SIGN_IN_SITE_MAX_CHARS} characters."
        )));
    }
    let origin = normalize_sign_in_origin(trimmed)?;
    let host = Url::parse(&origin)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.to_owned();
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .ok_or_else(|| BotError::new(SIGN_IN_ORIGIN_ERROR))?;
    if format!("{ACTION_PREFIX}{host}").chars().count() > BOT_HANDOFF_ACTION_MAX_CHARS {
        return Err(BotError::new("That site name is too long to show on a card. Use the site's main address."));
    }
    if let Some(where_value) = record.get("where")
        && where_value.as_str() != Some("browser")
        && where_value.as_str() != Some("computer")
    {
        return Err(BotError::new("`where` must be \"browser\" or \"computer\"."));
    }
    let why = handoff_why_of(record.get("why"))?;
    let target = record.get("where").and_then(Value::as_str).and_then(BotHandoffTarget::parse);
    Ok(SignInParams { origin, host, why, target })
}

fn parameters(targets: BotSignInTargets) -> Value {
    let where_description = match (targets.computer, targets.browser) {
        (true, true) => "Where the person signs in: your browser (the default), or your own computer.",
        (true, false) => "Where the person signs in: your own computer.",
        (false, _) => "Where the person signs in: your browser (the default), or your own computer once you have one.",
    };
    json!({
        "type": "object",
        "properties": {
            "site": {
                "type": "string",
                "minLength": 1,
                "maxLength": BOT_SIGN_IN_SITE_MAX_CHARS,
                "description": "The website to sign in to, as its name or https address, like github.com.",
            },
            "why": {
                "type": "string",
                "maxLength": BOT_HANDOFF_WHY_MAX_CHARS,
                "description": "Why you need the person signed in there.",
            },
            "where": {
                "anyOf": [
                    { "type": "string", "const": "browser" },
                    { "type": "string", "const": "computer" },
                ],
                "description": where_description,
            },
        },
        "required": ["site"],
    })
}

struct SchemaTool {
    description: String,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for SchemaTool {
    fn name(&self) -> &str {
        BOT_SIGN_IN_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Sign In"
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
        Err(ToolFailure("A sign-in needs the Bot's conversation.".to_owned()))
    }
}

struct BoundSignInTool {
    bot_id: String,
    handoffs: BotHandoffs,
    deps: BotSignInDeps,
    call: BotToolCall,
    description: String,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for BoundSignInTool {
    fn name(&self) -> &str {
        BOT_SIGN_IN_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Sign In"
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
        validate_tool_arguments(BOT_SIGN_IN_TOOL_NAME, &self.parameters, &arguments, None).map_err(ToolFailure)?;
        let params = parse_params(&raw).map_err(|error| ToolFailure(error.message().to_owned()))?;
        let has_browser = match &self.deps.has_browser {
            Some(lookup) => lookup(&self.bot_id).await,
            None => true,
        };
        let target =
            params.target.unwrap_or(if has_browser { BotHandoffTarget::Browser } else { BotHandoffTarget::Computer });
        let name = async || -> String {
            match &self.deps.bot_name {
                Some(lookup) => lookup(&self.bot_id).await.unwrap_or_else(|| "This Bot".to_owned()),
                None => "This Bot".to_owned(),
            }
        };
        if target == BotHandoffTarget::Computer {
            let has_computer = match &self.deps.has_computer {
                Some(lookup) => lookup(&self.bot_id).await,
                None => false,
            };
            if !has_computer {
                return Err(ToolFailure(format!("{} has no computer to sign in on yet.", name().await)));
            }
        }
        if target == BotHandoffTarget::Browser && !has_browser {
            return Err(ToolFailure(format!(
                "{} has no browser to sign in in. Use where: \"computer\".",
                name().await
            )));
        }
        let action = format!("{ACTION_PREFIX}{}", params.host);
        let memo = self
            .call
            .memo_value(BOT_SIGN_IN_MEMO, json!({ "waitId": random_uuid() }))
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
        let wait_id = memo
            .get("waitId")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolFailure("The sign-in wait id is unavailable.".to_owned()))?
            .to_owned();
        let answer = self
            .handoffs
            .request(crate::bot_handoffs::BotHandoffRequest {
                bot_id: self.bot_id.clone(),
                wait_id,
                tool_call_id: if tool_call_id.is_empty() { self.call.call_id.clone() } else { tool_call_id.to_owned() },
                kind: BotHandoffKind::SignIn,
                action: action.clone(),
                why: params.why.clone(),
                open: Some(HandoffOpenUrl { url: params.origin.clone() }),
                origin: Some(params.origin.clone()),
                target: Some(target),
                source: BotHandoffSource::Tool,
                rule: None,
                browser_target: None,
                signal: Some(self.call.signal.clone()),
            })
            .await
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
        let text = if answer.outcome == crate::contracts::BotHandoffOutcome::Done {
            sign_in_done_text(&params.origin, answer.note.as_deref(), target)
        } else {
            handoff_skipped_text(&action, answer.note.as_deref())
        };
        let mut details = serde_json::Map::new();
        details.insert("kind".into(), json!("sign_in"));
        details.insert("outcome".into(), json!(answer.outcome.as_str()));
        details.insert("action".into(), json!(action));
        details.insert("origin".into(), json!(params.origin));
        if let Some(note) = &answer.note {
            details.insert("note".into(), json!(note));
        }
        Ok(details_result(text, Value::Object(details)))
    }
}

/// `signInCandidate`.
pub fn sign_in_candidate(bot_id: &str, handoffs: &BotHandoffs, deps: BotSignInDeps) -> BotToolCandidate {
    let description = bot_sign_in_description(deps.targets);
    let parameters = to_aiden(&parameters(deps.targets));
    let schema: Arc<dyn AgentTool> =
        Arc::new(SchemaTool { description: description.clone(), parameters: parameters.clone() });
    let handoffs = handoffs.clone();
    let bot_id = bot_id.to_owned();
    BotToolCandidate::bound(schema, Some(BotToolReplay::Safe), move |call| {
        Arc::new(BoundSignInTool {
            bot_id: bot_id.clone(),
            handoffs: handoffs.clone(),
            deps: deps.clone(),
            call,
            description: description.clone(),
            parameters: parameters.clone(),
        })
    })
    .interactive()
}
