//! `api/mistral-conversations.js`: Mistral's own Chat Completions endpoint.
//!
//! Pi builds the request with camelCase names and renames them last, which moves the renamed ones
//! behind the others. The bodies here have the same order.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use aiden_json::{Object, Value};

use super::google_generative_ai::{make_strict_json_schema, resolve_json_schema_strict_sampling};
use super::{Headers, HttpRequest, ProtocolStream, body_text, default_user_agent};
use crate::error::{MAX_PROVIDER_ERROR_BODY_CHARS, RequestFailure, truncate_error_text};
use crate::event::{AssistantMessageEvent, tool_call_block};
use crate::hash::short_hash;
use crate::models::{calculate_cost, clamp_thinking_level};
use crate::options::clamp_max_tokens_to_context;
use crate::sse::SseFrame;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::transcript::{
    current_tools, normalize_context, render_system_message_update, resolve_transcript, system_message_text,
};
use crate::transform::transform_messages;
use crate::types::{
    AssistantMessage, CacheRetention, Content, Context, ImageContent, Message, MessageContent, Model,
    SimpleStreamOptions, StopReason, ThinkingContent, Tool, ToolCall, ToolResultMessage,
};

const TOOL_CALL_ID_LENGTH: usize = 9;
/// How long the response headers may take. A long answer is not cut off by it.
const HEADER_TIMEOUT: Duration = Duration::from_secs(60);

fn obj<const N: usize>(pairs: [(&'static str, Value); N]) -> Value {
    Value::Object(pairs.into_iter().collect())
}

/// `deriveMistralToolCallId(id, attempt)`: Mistral takes exactly nine letters and digits.
fn derive_tool_call_id(id: &str, attempt: u32) -> String {
    let normalized: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    if attempt == 0 && normalized.len() == TOOL_CALL_ID_LENGTH {
        return normalized;
    }
    let base = if normalized.is_empty() { id } else { &normalized };
    let seed = if attempt == 0 { base.to_owned() } else { format!("{base}:{attempt}") };
    short_hash(&seed).chars().take(TOOL_CALL_ID_LENGTH).collect()
}

/// `createMistralToolCallIdNormalizer()`: the same id for a call and its result, and another one for
/// every other call.
#[derive(Default)]
struct ToolCallIds {
    by_id: HashMap<String, String>,
    owner: HashMap<String, String>,
}

impl ToolCallIds {
    fn normalize(&mut self, id: &str) -> String {
        if let Some(known) = self.by_id.get(id) {
            return known.clone();
        }
        let mut attempt = 0;
        loop {
            let candidate = derive_tool_call_id(id, attempt);
            if self.owner.get(&candidate).is_none_or(|owner| owner == id) {
                self.by_id.insert(id.to_owned(), candidate.clone());
                self.owner.insert(candidate.clone(), id.to_owned());
                return candidate;
            }
            attempt += 1;
        }
    }
}

fn text_chunk(text: &str) -> Value {
    obj([("type", Value::from("text")), ("text", Value::from(text))])
}

fn image_chunk(image: &ImageContent) -> Value {
    let url = format!("data:{};base64,{}", image.mime_type, image.data);
    obj([("type", Value::from("image_url")), ("image_url", Value::from(url))])
}

fn system_message(message: Value) -> Value {
    obj([("role", Value::from("system")), ("content", message)])
}

fn user_message(content: Value) -> Value {
    obj([("role", Value::from("user")), ("content", content)])
}

fn assistant_message(assistant: &AssistantMessage) -> Option<Value> {
    let (mut parts, mut calls) = (Vec::new(), Vec::new());
    for block in &assistant.content {
        match block {
            Content::Text(text) if !text.text.trim().is_empty() => parts.push(text_chunk(&text.text)),
            Content::Thinking(thinking) if !thinking.thinking.trim().is_empty() => {
                let text = Value::Array(vec![text_chunk(&thinking.thinking)]);
                parts.push(obj([("type", Value::from("thinking")), ("thinking", text)]));
            }
            Content::ToolCall(call) => {
                let arguments = aiden_json::to_string(&Value::Object(call.arguments.clone()));
                let function = obj([("name", Value::from(call.name.as_str())), ("arguments", Value::from(arguments))]);
                calls.push(obj([
                    ("id", Value::from(call.id.as_str())),
                    ("type", Value::from("function")),
                    ("function", function),
                    ("index", Value::from(0)),
                ]));
            }
            Content::Text(_) | Content::Thinking(_) | Content::Image(_) => {}
        }
    }
    if parts.is_empty() && calls.is_empty() {
        return None;
    }
    let mut message = Object::new();
    message.insert("role", Value::from("assistant"));
    message.insert("prefix", Value::Bool(false));
    if !parts.is_empty() {
        message.insert("content", Value::Array(parts));
    }
    if !calls.is_empty() {
        message.insert("tool_calls", Value::Array(calls));
    }
    Some(Value::Object(message))
}

/// `buildToolResultText(text, hasImages, supportsImages, isError)`.
fn tool_result_text(text: &str, has_images: bool, supports_images: bool, is_error: bool) -> String {
    let prefix = if is_error { "[tool error] " } else { "" };
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        let omitted = has_images && !supports_images;
        let suffix = if omitted { "\n[tool image omitted: model does not support images]" } else { "" };
        return format!("{prefix}{trimmed}{suffix}");
    }
    let said = match (has_images, supports_images) {
        (true, true) => "(see attached image)",
        (true, false) => "(image omitted: model does not support images)",
        (false, _) => "(no tool output)",
    };
    format!("{prefix}{said}")
}

fn tool_message(result: &ToolResultMessage, supports_images: bool) -> Value {
    let texts: Vec<&str> = result
        .content
        .iter()
        .filter_map(|block| match block {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    let images: Vec<&ImageContent> = result
        .content
        .iter()
        .filter_map(|block| match block {
            Content::Image(image) => Some(image),
            _ => None,
        })
        .collect();
    let text = tool_result_text(&texts.join("\n"), !images.is_empty(), supports_images, result.is_error);
    let mut content = vec![text_chunk(&text)];
    if supports_images {
        content.extend(images.into_iter().map(image_chunk));
    }
    obj([
        ("role", Value::from("tool")),
        ("name", Value::from(result.tool_name.as_str())),
        ("content", Value::Array(content)),
        ("tool_call_id", Value::from(result.tool_call_id.as_str())),
    ])
}

/// `toChatMessages(messages, supportsImages)`. An image is already a placeholder text here when the
/// model takes none.
fn chat_messages(messages: &[Message], supports_images: bool) -> Vec<Value> {
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message {
            Message::System(system) => {
                let text = if index == 0 { system_message_text(system) } else { render_system_message_update(system) };
                if !text.is_empty() {
                    out.push(system_message(Value::from(text)));
                }
            }
            Message::User(user) => match &user.content {
                MessageContent::Text(text) => out.push(user_message(Value::from(text.as_str()))),
                MessageContent::Blocks(blocks) => {
                    let content: Vec<Value> = blocks
                        .iter()
                        .filter_map(|block| match block {
                            Content::Text(text) => Some(text_chunk(&text.text)),
                            Content::Image(image) if supports_images => Some(image_chunk(image)),
                            _ => None,
                        })
                        .collect();
                    if !content.is_empty() {
                        out.push(user_message(Value::Array(content)));
                    }
                }
            },
            Message::Assistant(assistant) => out.extend(assistant_message(assistant)),
            Message::ToolResult(result) => out.push(tool_message(result, supports_images)),
        }
    }
    out
}

/// `toFunctionTools(tools, supportsStrictMode)`.
fn function_tools(tools: &[Tool], supports_strict_mode: bool) -> Result<Value, String> {
    let tools = tools.iter().map(|tool| {
        let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode)? == Some(true);
        let parameters = if strict { make_strict_json_schema(&tool.parameters)? } else { tool.parameters.clone() };
        let function = obj([
            ("name", Value::from(tool.name.as_str())),
            ("description", Value::from(tool.description.as_str())),
            ("parameters", parameters),
            ("strict", Value::Bool(strict)),
        ]);
        Ok(obj([("type", Value::from("function")), ("function", function)]))
    });
    tools.collect::<Result<Vec<_>, String>>().map(Value::Array)
}

/// The session whose prompt Mistral keeps, unless caching is off.
fn cached_session(options: &SimpleStreamOptions) -> Option<&str> {
    let off = options.cache_retention == Some(CacheRetention::None);
    options.session_id.as_deref().filter(|session| !off && !session.is_empty())
}

/// The body: `buildChatPayload` after `toMistralWirePayload`.
fn build_body(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<Object, String> {
    let compat = |name: &str| model.compat_bool(name).unwrap_or(false);
    let messages = normalize_context(context);
    let transcript = resolve_transcript(&messages, compat("supportsMidConvoSystemMessages"));
    let ids = RefCell::new(ToolCallIds::default());
    let normalize = |id: &str, _: &AssistantMessage| ids.borrow_mut().normalize(id);
    let transformed = transform_messages(&transcript, model, Some(&normalize), 0.0);

    let mut body = Object::new();
    body.insert("model", Value::from(model.id.as_str()));
    body.insert("stream", Value::Bool(true));
    body.insert("messages", Value::Array(chat_messages(&transformed, model.accepts_images())));
    let tools = current_tools(&transcript);
    if !tools.is_empty() {
        // Strict tools are opt-in: Mistral Large 4 can go silent for minutes before a strict call.
        body.insert("tools", function_tools(&tools, compat("supportsStrictMode"))?);
    }
    if let Some(temperature) = options.temperature {
        body.insert("temperature", Value::from(temperature));
    }
    let limit = clamp_max_tokens_to_context(model, &messages, options.max_tokens.unwrap_or(model.max_tokens));
    body.insert("max_tokens", Value::from(limit));
    if let Some(choice) = options.tool_choice.as_deref().filter(|choice| !choice.is_empty()) {
        body.insert("tool_choice", Value::from(choice));
    }
    if model.reasoning {
        let level = options.reasoning.as_deref().map(|level| clamp_thinking_level(model, level));
        let level = level.filter(|level| *level != "off");
        if model.thinking_level_map.is_some() {
            let mapped = model.thinking_map(level.unwrap_or("off")).and_then(Value::as_str);
            if let Some(effort) = mapped.or(level.map(|_| "high")) {
                body.insert("reasoning_effort", Value::from(effort));
            }
        } else if level.is_some() {
            body.insert("prompt_mode", Value::from("reasoning"));
        }
    }
    if let Some(session) = cached_session(options) {
        body.insert("prompt_cache_key", Value::from(session));
    }
    Ok(body)
}

/// `streamSimple` up to the request.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    let api_key = options
        .api_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
    let body = build_body(model, context, options)?;
    let mut headers = Headers::default();
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.set("accept", Some("text/event-stream"));
    headers.set("authorization", Some(&format!("Bearer {api_key}")));
    headers.set("content-type", Some("application/json"));
    headers.merge_object(model.headers.as_ref());
    headers.merge_options(&options.headers);
    let affinity = |name: &str| name.eq_ignore_ascii_case("x-affinity");
    let own_affinity = model.headers.iter().flat_map(Object::keys).any(|name| affinity(name))
        || options.headers.iter().any(|(name, _)| affinity(name));
    if let Some(session) = cached_session(options).filter(|_| !own_affinity) {
        headers.set("x-affinity", Some(session));
    }
    let address = model.base_url.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    Ok(HttpRequest {
        url: format!("{address}/v1/chat/completions"),
        headers: headers.into_vec(),
        body: body_text(&body),
    })
}

/// `mapChatStopReason(reason)`.
fn map_stop_reason(reason: &str) -> (StopReason, Option<String>) {
    match reason {
        "stop" => (StopReason::Stop, None),
        "length" | "model_length" => (StopReason::Length, None),
        "tool_calls" => (StopReason::ToolUse, None),
        other => (StopReason::Error, Some(format!("Provider stopped with: {other}"))),
    }
}

/// `getMistralCachedPromptTokens(usage, promptTokens)`: Mistral's servers name the count in several ways.
fn cached_prompt_tokens(usage: &Value, prompt_tokens: f64) -> f64 {
    let detail = |details: &str, name: &str| usage.get(details).and_then(|details| details.get(name));
    let found = [
        detail("promptTokensDetails", "cachedTokens"),
        detail("prompt_tokens_details", "cached_tokens"),
        detail("promptTokenDetails", "cachedTokens"),
        detail("prompt_token_details", "cached_tokens"),
        usage.get("numCachedTokens"),
        usage.get("num_cached_tokens"),
    ];
    let cached = found.into_iter().flatten().find(|value| !value.is_null()).and_then(Value::as_f64).unwrap_or(0.0);
    cached.max(0.0).min(prompt_tokens)
}

/// How a stream names one tool call.
#[derive(Debug, PartialEq)]
enum CallKey {
    Index(i64),
    Id(String),
}

#[derive(Debug)]
struct OpenCall {
    key: CallKey,
    content_index: usize,
    arguments: ToolCallArgumentsStream,
}

/// The stream parser (`consumeChatStream` and what follows it).
#[derive(Debug)]
pub struct Parser {
    model: Model,
    output: AssistantMessage,
    /// The text or thinking block still being written.
    current: Option<usize>,
    calls: Vec<OpenCall>,
    done: bool,
}

impl Parser {
    /// A parser for `model`, stamping the message with `timestamp` (`Date.now()`).
    pub fn new(model: &Model, timestamp: f64) -> Self {
        Self {
            model: model.clone(),
            output: AssistantMessage::pending(model, timestamp),
            current: None,
            calls: Vec::new(),
            done: false,
        }
    }

    fn finish_current(&mut self, events: &mut Vec<AssistantMessageEvent>) {
        let Some(content_index) = self.current.take() else { return };
        match &self.output.content[content_index] {
            Content::Text(text) => {
                events.push(AssistantMessageEvent::TextEnd { content_index, content: text.text.clone() });
            }
            Content::Thinking(thinking) => {
                events.push(AssistantMessageEvent::ThinkingEnd { content_index, content: thinking.thinking.clone() });
            }
            Content::Image(_) | Content::ToolCall(_) => {}
        }
    }

    /// Empty pieces are skipped: a block opened for one would split the thinking around it, which
    /// Mistral rejects when it comes back.
    fn text(&mut self, delta: &str, events: &mut Vec<AssistantMessageEvent>) {
        if delta.is_empty() {
            return;
        }
        let open = self.current.filter(|index| matches!(self.output.content[*index], Content::Text(_)));
        let content_index = open.unwrap_or_else(|| {
            self.finish_current(events);
            self.output.content.push(Content::text(""));
            let content_index = self.output.content.len() - 1;
            self.current = Some(content_index);
            events.push(AssistantMessageEvent::TextStart { content_index });
            content_index
        });
        if let Content::Text(text) = &mut self.output.content[content_index] {
            text.text.push_str(delta);
        }
        events.push(AssistantMessageEvent::TextDelta { content_index, delta: delta.to_owned() });
    }

    fn thinking(&mut self, delta: &str, events: &mut Vec<AssistantMessageEvent>) {
        if delta.is_empty() {
            return;
        }
        let open = self.current.filter(|index| matches!(self.output.content[*index], Content::Thinking(_)));
        let content_index = open.unwrap_or_else(|| {
            self.finish_current(events);
            self.output.content.push(Content::Thinking(ThinkingContent {
                thinking: String::new(),
                thinking_signature: None,
                redacted: None,
            }));
            let content_index = self.output.content.len() - 1;
            self.current = Some(content_index);
            events.push(AssistantMessageEvent::ThinkingStart { content_index });
            content_index
        });
        if let Content::Thinking(thinking) = &mut self.output.content[content_index] {
            thinking.thinking.push_str(delta);
        }
        events.push(AssistantMessageEvent::ThinkingDelta { content_index, delta: delta.to_owned() });
    }

    fn content(&mut self, content: &Value, events: &mut Vec<AssistantMessageEvent>) {
        if let Some(text) = content.as_str() {
            return self.text(text, events);
        }
        for item in content.as_array().into_iter().flatten() {
            if let Some(text) = item.as_str() {
                self.text(text, events);
                continue;
            }
            match item.get("type").and_then(Value::as_str) {
                Some("thinking") => {
                    let parts = item.get("thinking").and_then(Value::as_array).into_iter().flatten();
                    let text: String = parts.filter_map(|part| part.get("text").and_then(Value::as_str)).collect();
                    self.thinking(&text, events);
                }
                Some("text") => self.text(item.get("text").and_then(Value::as_str).unwrap_or_default(), events),
                _ => {}
            }
        }
    }

    fn tool_call(&mut self, call: &Value, events: &mut Vec<AssistantMessageEvent>) {
        self.finish_current(events);
        let index = call.get("index").and_then(Value::as_f64).map(|index| index as i64);
        let id = call.get("id").and_then(Value::as_str).filter(|id| !id.is_empty() && *id != "null");
        let id = id.map_or_else(|| derive_tool_call_id(&format!("toolcall:{}", index.unwrap_or(0)), 0), str::to_owned);
        let function = call.get("function");
        let key = index.map_or_else(|| CallKey::Id(id.clone()), CallKey::Index);
        let at = self.calls.iter().position(|open| open.key == key).unwrap_or_else(|| {
            let name = function.and_then(|function| function.get("name")).and_then(Value::as_str);
            self.output.content.push(Content::ToolCall(ToolCall {
                id,
                name: name.unwrap_or_default().to_owned(),
                arguments: Object::new(),
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            }));
            let content_index = self.output.content.len() - 1;
            self.calls.push(OpenCall { key, content_index, arguments: ToolCallArgumentsStream::default() });
            let partial = tool_call_block(&self.output.content, content_index);
            events.push(AssistantMessageEvent::ToolcallStart { content_index, partial });
            self.calls.len() - 1
        });
        let delta = match function.and_then(|function| function.get("arguments")) {
            Some(Value::String(text)) => text.to_string(),
            Some(value) if !value.is_null() => aiden_json::to_string(value),
            _ => "{}".to_owned(),
        };
        let open = &mut self.calls[at];
        let content_index = open.content_index;
        let arguments = open.arguments.append(&delta);
        if let Content::ToolCall(block) = &mut self.output.content[content_index] {
            block.arguments = arguments;
        }
        let partial = tool_call_block(&self.output.content, content_index);
        events.push(AssistantMessageEvent::ToolcallDelta { content_index, delta, partial });
    }

    fn usage(&mut self, usage: &Value) {
        let count = |name: &str| usage.get(name).and_then(Value::as_f64).unwrap_or(0.0);
        let prompt_tokens = count("prompt_tokens");
        let cached = cached_prompt_tokens(usage, prompt_tokens);
        let counted = &mut self.output.usage;
        counted.input = (prompt_tokens - cached).max(0.0);
        counted.output = count("completion_tokens");
        counted.cache_read = cached;
        counted.cache_write = 0.0;
        let total = count("total_tokens");
        counted.total_tokens = if total == 0.0 { counted.input + counted.output + counted.cache_read } else { total };
        calculate_cost(&self.model, counted);
    }

    fn chunk(&mut self, chunk: &Value, choices: &[Value], events: &mut Vec<AssistantMessageEvent>) {
        if self.output.response_id.as_deref().is_none_or(str::is_empty) {
            self.output.response_id = chunk.get("id").and_then(Value::as_str).map(str::to_owned);
        }
        if let Some(usage) = chunk.get("usage").filter(|usage| usage.is_object()) {
            self.usage(usage);
        }
        let Some(choice) = choices.first() else { return };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str).filter(|reason| !reason.is_empty()) {
            self.output.raw_stop_reason = Some(reason.to_owned());
            let (stop, message) = map_stop_reason(reason);
            self.output.stop_reason = stop;
            if message.is_some() {
                self.output.error_message = message;
            }
        }
        let Some(delta) = choice.get("delta") else { return };
        if let Some(content) = delta.get("content") {
            self.content(content, events);
        }
        for call in delta.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
            self.tool_call(call, events);
        }
    }
}

impl ProtocolStream for Parser {
    fn output(&self) -> &AssistantMessage {
        &self.output
    }

    fn output_mut(&mut self) -> &mut AssistantMessage {
        &mut self.output
    }

    fn flush_trailing_event(&self) -> bool {
        true
    }

    fn finished(&self) -> bool {
        self.done
    }

    fn header_timeout(&self) -> Option<(Duration, String)> {
        let text = format!("Mistral response headers timed out after {}ms", HEADER_TIMEOUT.as_millis());
        Some((HEADER_TIMEOUT, text))
    }

    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        let data = frame.data.trim();
        if self.done || data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let chunk = aiden_json::parse(data).map_err(|error| error.to_string())?;
        let choices = chunk.get("choices").and_then(Value::as_array).ok_or("Invalid Mistral streaming event")?;
        self.chunk(&chunk, choices, events);
        Ok(())
    }

    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        self.finish_current(events);
        for open in std::mem::take(&mut self.calls) {
            let (arguments, error) = open.arguments.finish();
            let content_index = open.content_index;
            if let Content::ToolCall(block) = &mut self.output.content[content_index] {
                block.arguments = arguments;
                block.arguments_error = error;
                let tool_call = block.clone();
                events.push(AssistantMessageEvent::ToolcallEnd { content_index, tool_call });
            }
        }
        match self.output.stop_reason {
            StopReason::Pending => Err("Mistral stream ended without a finish reason".to_owned()),
            StopReason::Aborted | StopReason::Error => {
                Err(self.output.error_message.clone().unwrap_or_else(|| "An unknown error occurred".to_owned()))
            }
            reason => {
                events.push(AssistantMessageEvent::Done { reason, message: self.output.clone() });
                Ok(())
            }
        }
    }

    fn failure_message(&mut self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => {
                let body = body.trim();
                let said = if body.is_empty() {
                    let reason =
                        ureq::http::StatusCode::from_u16(*status).ok().and_then(|code| code.canonical_reason());
                    reason.map_or_else(|| format!("Request failed with status {status}"), str::to_owned)
                } else {
                    truncate_error_text(body, MAX_PROVIDER_ERROR_BODY_CHARS)
                };
                format!("Mistral API error ({status}): {said}")
            }
            RequestFailure::Connection(detail) => format!("fetch failed: {detail}"),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rust-only: a shortened id that another call has already is not given out twice.
    #[test]
    fn two_calls_never_share_a_tool_call_id() {
        let mut ids = ToolCallIds::default();
        assert_eq!(ids.normalize("abc-123xyz"), "abc123xyz");
        let second = ids.normalize("abc_123xyz");
        assert_ne!(second, "abc123xyz");
        assert_eq!(second.len(), TOOL_CALL_ID_LENGTH);
        assert_eq!(ids.normalize("abc_123xyz"), second);
        assert_eq!(ids.normalize("abc-123xyz"), "abc123xyz");
    }
}
