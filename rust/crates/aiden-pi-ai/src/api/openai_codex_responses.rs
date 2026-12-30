//! `api/openai-codex-responses.js`: the Responses API as the ChatGPT (Codex) backend speaks it.
//!
//! Only Pi's HTTP server-sent-events transport is ported; Aiden has no Codex WebSocket, which
//! `aiden_providers::codex_transport` already treats as "use SSE". The body is sent as plain JSON,
//! Pi's own fallback when zstd is unavailable. As in [`super::openai_responses`], grammar tools,
//! strict JSON-schema tools and service tiers are not ported. Pi retries only when asked to
//! (`maxRetries` defaults to 0), so a request is sent once.

use aiden_json::{Object, Value};
use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

use super::openai_responses::{self, Compat, EffortBaseline};
use super::{
    Headers, HttpRequest, ProtocolStream, body_text, default_user_agent, reasoning_effort, resolve_cache_retention,
};
use crate::error::RequestFailure;
use crate::event::AssistantMessageEvent;
use crate::options::clamp_max_tokens_to_context;
use crate::sse::SseFrame;
use crate::transcript::{normalize_context, resolve_transcript, resolve_transcript_tools};
use crate::types::{AssistantMessage, CacheRetention, Context, Model, SimpleStreamOptions};

const DEFAULT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api";
const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";
const MIN_OUTPUT_TOKENS: f64 = 16.0;
const CODEX_RESPONSE_STATUSES: [&str; 6] = ["completed", "incomplete", "failed", "cancelled", "queued", "in_progress"];

fn compat(model: &Model) -> Compat {
    Compat {
        supports_strict_mode: model.compat_bool("supportsStrictMode").unwrap_or(true),
        ..openai_responses::compat(model)
    }
}

/// `streamSimple`'s `reasoningEffort`: off is sent as `none` by a reasoning model.
fn requested_effort(model: &Model, options: &SimpleStreamOptions) -> Option<String> {
    reasoning_effort(model, options).or_else(|| model.reasoning.then(|| "none".to_owned()))
}

/// `resolveReasoningEffort`: `None` when the model takes no reasoning field for this level.
fn resolve_effort(model: &Model, effort: &str) -> Option<Value> {
    if effort == "none" {
        return match model.thinking_map("off") {
            None => Some(Value::from("none")),
            Some(Value::Null) => None,
            Some(mapped) => Some(mapped.clone()),
        };
    }
    Some(super::mapped_effort(model, effort))
}

/// `getConfigurationUpdateEffort`.
fn configuration_update_effort(model: &Model, options: &SimpleStreamOptions) -> Option<String> {
    if !compat(model).supports_mid_convo_effort {
        return None;
    }
    resolve_effort(model, &requested_effort(model, options)?)?.as_str().map(str::to_owned)
}

/// `resolveCodexUrl`.
fn resolve_url(base_url: &str) -> String {
    let raw = if base_url.trim().is_empty() { DEFAULT_CODEX_BASE_URL } else { base_url };
    let base = raw.trim_end_matches('/');
    if base.ends_with("/codex/responses") {
        base.to_owned()
    } else if base.ends_with("/codex") {
        format!("{base}/responses")
    } else {
        format!("{base}/codex/responses")
    }
}

/// The ChatGPT account a Codex access token belongs to (its `chatgpt_account_id` claim).
pub fn account_id(token: &str) -> Option<String> {
    let mut parts = token.split('.');
    let (Some(_), Some(payload), Some(_), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    let payload = payload.trim_end_matches('=').replace('-', "+").replace('_', "/");
    let engine = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let claims = aiden_json::parse(&String::from_utf8(engine.decode(payload).ok()?).ok()?).ok()?;
    let id = claims.get(JWT_CLAIM_PATH)?.get("chatgpt_account_id")?.as_str()?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// Codex sends `strict: null` where the public API sends `false`.
fn null_strict(tools: &mut [Value]) {
    for tool in tools {
        if let Value::Object(tool) = tool
            && tool.get("strict").is_some()
        {
            tool.insert("strict", Value::Null);
        }
    }
}

/// `streamSimple` up to the request.
///
/// # Errors
/// There is no access token, or it names no ChatGPT account.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    let token = options
        .api_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
    let account = account_id(token).ok_or_else(|| "Failed to extract accountId from token".to_owned())?;
    let c = compat(model);
    let messages = normalize_context(context);
    let max_tokens = clamp_max_tokens_to_context(model, &messages, options.max_tokens.unwrap_or(model.max_tokens));
    let effort = requested_effort(model, options);
    let configuration_effort = configuration_update_effort(model, options);
    let normalized = resolve_transcript(&messages, c.supports_mid_convo_system_messages);
    let request_tools = resolve_transcript_tools(&normalized, openai_responses::tool_support(&c)).request_tools;
    // On the Codex backend a fixed medium with a high update can reason less than a request-level
    // high, so the transcript's first effort is the request's own.
    let (mut input, request_effort) = openai_responses::render_transcript(
        model,
        &normalized,
        &c,
        configuration_effort.as_deref(),
        EffortBaseline::Initial,
    );
    for item in &mut input {
        if let Value::Object(item) = item
            && matches!(item.get("type").and_then(Value::as_str), Some("additional_tools" | "tool_search_output"))
            && let Some(Value::Array(tools)) = item.get_mut("tools")
        {
            null_strict(tools);
        }
    }
    let session = (resolve_cache_retention(options) != CacheRetention::None)
        .then_some(options.session_id.as_deref())
        .flatten()
        .map(super::openai_completions::clamp_prompt_cache_key);

    let mut body = Object::new();
    body.insert("model", Value::from(model.id.as_str()));
    body.insert("store", Value::Bool(false));
    body.insert("stream", Value::Bool(true));
    body.insert("input", Value::Array(input));
    body.insert("text", openai_responses::obj([("verbosity", Value::from("low"))]));
    body.insert("include", Value::Array(vec![Value::from("reasoning.encrypted_content")]));
    if let Some(session) = &session {
        body.insert("prompt_cache_key", Value::from(session.as_str()));
    }
    body.insert("tool_choice", Value::from(options.tool_choice.as_deref().unwrap_or("auto")));
    body.insert("parallel_tool_calls", Value::Bool(true));
    if max_tokens != 0.0 && !max_tokens.is_nan() && c.supports_max_output_tokens {
        body.insert("max_output_tokens", Value::Number(max_tokens.max(MIN_OUTPUT_TOKENS)));
    }
    if let Some(temperature) = options.temperature {
        body.insert("temperature", Value::Number(temperature));
    }
    if !request_tools.is_empty() {
        let mut tools = openai_responses::convert_tools(&request_tools, c.supports_strict_mode, false);
        null_strict(&mut tools);
        body.insert("tools", Value::Array(tools));
    }
    let effort = match request_effort {
        Some(effort) => Some(Value::from(effort)),
        None => effort.and_then(|effort| resolve_effort(model, &effort)),
    };
    if let Some(effort) = effort {
        body.insert("reasoning", openai_responses::obj([("effort", effort), ("summary", Value::from("auto"))]));
    }

    let mut headers = Headers::default();
    // Codex expects an originator on every request; it is not attribution.
    headers.set("originator", Some("pi"));
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.merge_object(model.headers.as_ref());
    headers.merge_options(&options.headers);
    headers.set("authorization", Some(&format!("Bearer {token}")));
    headers.set("chatgpt-account-id", Some(&account));
    headers.set("openai-beta", Some("responses=experimental"));
    headers.set("accept", Some("text/event-stream"));
    headers.set("content-type", Some("application/json"));
    if let Some(session) = &session {
        headers.set("session-id", Some(session));
        headers.set("x-client-request-id", Some(session));
    }
    Ok(HttpRequest { url: resolve_url(&model.base_url), headers: headers.into_vec(), body: body_text(&body) })
}

/// `parseErrorResponse`: `friendlyMessage || message`.
fn http_error(status: u16, raw: &str, now: f64) -> String {
    let fallback = || {
        if raw.is_empty() {
            let reason = ureq::http::StatusCode::from_u16(status).ok().and_then(|status| status.canonical_reason());
            reason.unwrap_or("Request failed").to_owned()
        } else {
            raw.to_owned()
        }
    };
    let Ok(parsed) = aiden_json::parse(raw) else { return fallback() };
    let Some(error) = parsed.get("error") else { return fallback() };
    let text = |name: &str| error.get(name).and_then(Value::as_str).filter(|text| !text.is_empty());
    let code = text("code").or_else(|| text("type")).unwrap_or_default().to_ascii_lowercase();
    let limited = ["usage_limit_reached", "usage_not_included", "rate_limit_exceeded"];
    if !matches!(error, Value::Null) && (status == 429 || limited.iter().any(|limit| code.contains(limit))) {
        let plan = text("plan_type").map(|plan| format!(" ({} plan)", plan.to_lowercase())).unwrap_or_default();
        let when = error
            .get("resets_at")
            .and_then(Value::as_f64)
            .filter(|at| *at != 0.0)
            .map(|at| format!(" Try again in ~{} min.", ((at * 1000.0 - now) / 60_000.0).round().max(0.0)))
            .unwrap_or_default();
        return format!("You have hit your ChatGPT usage limit{plan}.{when}");
    }
    text("message").map_or_else(fallback, str::to_owned)
}

/// `mapCodexEvents` over the shared Responses parser.
#[derive(Debug)]
pub struct Parser {
    inner: openai_responses::Parser,
    started: f64,
    finished: bool,
}

impl Parser {
    /// A parser for `model`; `timestamp` is when the request was made.
    pub fn new(model: &Model, options: &SimpleStreamOptions, timestamp: f64) -> Self {
        let mut inner = openai_responses::Parser::new(model, options, timestamp);
        inner.output_mut().provider_thinking_level = configuration_update_effort(model, options);
        Self { inner, started: timestamp, finished: false }
    }
}

impl ProtocolStream for Parser {
    fn output(&self) -> &AssistantMessage {
        self.inner.output()
    }

    fn output_mut(&mut self) -> &mut AssistantMessage {
        self.inner.output_mut()
    }

    fn flush_trailing_event(&self) -> bool {
        true
    }

    fn finished(&self) -> bool {
        self.finished
    }

    fn abort_message(&self) -> &'static str {
        "Request was aborted"
    }

    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        let data = frame.data.trim();
        if self.finished || data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let event = aiden_json::parse(data).map_err(|error| format!("Invalid Codex SSE JSON: {error}"))?;
        let text = |value: Option<&Value>, name: &str| {
            value.and_then(|value| value.get(name)).and_then(Value::as_str).map(str::to_owned)
        };
        match event.get("type").and_then(Value::as_str) {
            None | Some("") => Ok(()),
            Some("error") => {
                let nested = event.get("error");
                let field = |name: &str| text(Some(&event), name).or_else(|| text(nested, name));
                let detail = field("message")
                    .filter(|message| !message.is_empty())
                    .or_else(|| field("code").filter(|code| !code.is_empty()))
                    .unwrap_or_else(|| aiden_json::to_string(&event));
                Err(format!("Codex error: {detail}"))
            }
            Some("response.failed") => {
                let error = event.get("response").and_then(|response| response.get("error"));
                Err(text(error, "message")
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| "Codex response failed".to_owned()))
            }
            Some("response.done" | "response.completed" | "response.incomplete") => {
                self.finished = true;
                let mut mapped = event.as_object().cloned().unwrap_or_default();
                mapped.insert("type", Value::from("response.completed"));
                if let Some(Value::Object(response)) = mapped.get_mut("response") {
                    if let Some(Value::Bool(end_turn)) = response.get("end_turn") {
                        self.inner.output_mut().end_turn = Some(*end_turn);
                    }
                    let known = response
                        .get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|status| CODEX_RESPONSE_STATUSES.contains(&status));
                    if !known {
                        response.insert("status", Value::Null);
                    }
                }
                self.inner.event(&Value::Object(mapped), events)
            }
            Some(_) => self.inner.event(&event, events),
        }
    }

    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        self.inner.end(events)
    }

    fn failure_message(&mut self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => http_error(*status, body, self.started),
            RequestFailure::Connection(detail) if detail.is_empty() => "fetch failed".to_owned(),
            RequestFailure::Connection(detail) => format!("fetch failed: {detail}"),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }
}
