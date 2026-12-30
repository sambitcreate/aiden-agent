//! `api/pi-messages.js`: Pi's own message protocol, which the Radius gateway speaks. The request is
//! `{ model, context, options }`; the answer is a stream of assistant-message events that ends with
//! `done` or `error`.

use std::collections::HashMap;

use aiden_json::{Object, Value, json};

use super::{Headers, HttpRequest, ProtocolStream, body_text, default_user_agent, error_event};
use crate::error::{RequestFailure, truncate_error_text};
use crate::event::{AssistantMessageEvent, MAX_CONTENT_BLOCKS, tool_call_block};
use crate::sse::SseFrame;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::transcript::normalize_context;
use crate::types::{
    AssistantMessage, CacheRetention, Content, Context, Model, SimpleStreamOptions, StopReason, TextContent,
    ThinkingContent, ToolCall,
};

const MAX_ERROR_BODY_CHARS: usize = 8_192;

/// `streamSimple` up to the request.
///
/// # Errors
/// There is no API key.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    let api_key = options.api_key.as_deref().filter(|key| !key.is_empty());
    let api_key = api_key.ok_or_else(|| format!("No API key provided for provider \"{}\"", model.provider))?;
    let retention = options.cache_retention.map(|retention| match retention {
        CacheRetention::None => "none",
        CacheRetention::Short => "short",
        CacheRetention::Long => "long",
    });
    let mut settings = Object::new();
    for (name, value) in [
        ("temperature", options.temperature.map(Value::from)),
        ("maxTokens", options.max_tokens.map(Value::from)),
        ("reasoning", options.reasoning.as_deref().filter(|level| *level != "off").map(Value::from)),
        ("cacheRetention", retention.map(Value::from)),
        ("sessionId", options.session_id.as_deref().map(Value::from)),
        ("toolChoice", options.tool_choice.as_deref().map(Value::from)),
    ] {
        if let Some(value) = value {
            settings.insert(name, value);
        }
    }
    let messages: Vec<Value> = normalize_context(context)
        .iter()
        .map(aiden_json::to_value)
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())?;
    let mut body = Object::new();
    body.insert("model", Value::from(model.id.as_str()));
    body.insert("context", json!({ "messages": messages }));
    body.insert("options", Value::Object(settings));

    let mut headers = Headers::default();
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.set("authorization", Some(&format!("Bearer {api_key}")));
    headers.set("accept", Some("text/event-stream"));
    headers.set("content-type", Some("application/json"));
    headers.merge_object(model.headers.as_ref());
    headers.merge_options(&options.headers);
    Ok(HttpRequest {
        url: format!("{}/messages", model.base_url.trim_end_matches('/')),
        headers: headers.into_vec(),
        body: body_text(&body),
    })
}

/// `createEventConverter`.
#[derive(Debug)]
pub struct Parser {
    output: AssistantMessage,
    arguments: HashMap<usize, ToolCallArgumentsStream>,
    finished: bool,
}

fn text<'a>(event: &'a Value, name: &str) -> Option<&'a str> {
    event.get(name).and_then(Value::as_str)
}

fn owned(event: &Value, name: &str) -> Option<String> {
    text(event, name).map(str::to_owned)
}

impl Parser {
    /// A parser for `model`; `timestamp` is when the request was made.
    pub fn new(model: &Model, timestamp: f64) -> Self {
        Self { output: AssistantMessage::pending(model, timestamp), arguments: HashMap::new(), finished: false }
    }

    /// The block an event is about. A start adds the next one; every other event needs one.
    fn content_index(&self, event: &Value, kind: &str) -> Result<usize, String> {
        let blocks = self.output.content.len();
        let given = event.get("contentIndex");
        let index = given.and_then(Value::as_f64).filter(|index| index.fract() == 0.0 && *index >= 0.0);
        let end = if kind.ends_with("_start") { (blocks + 1).min(MAX_CONTENT_BLOCKS) } else { blocks };
        index.filter(|index| *index < end as f64).map(|index| index as usize).ok_or_else(|| {
            let given = given.map_or_else(|| "undefined".to_owned(), aiden_json::to_string);
            format!("Invalid contentIndex {given} in pi-messages {kind} event")
        })
    }

    /// Adds the block of a start event.
    fn start(&mut self, index: usize, block: Content) {
        match self.output.content.get_mut(index) {
            Some(existing) => *existing = block,
            None => self.output.content.push(block),
        }
    }

    /// What `done` and `error` say about the whole reply.
    fn terminal(&mut self, event: &Value) -> Result<(), String> {
        self.finished = true;
        if let Some(usage) = event.get("usage") {
            self.output.usage = aiden_json::from_value(usage.clone())
                .map_err(|error| format!("Invalid usage in pi-messages event: {error}"))?;
        }
        self.output.response_id = owned(event, "responseId");
        self.output.response_model = owned(event, "responseModel");
        self.output.provider_thinking_level = owned(event, "providerThinkingLevel");
        if let Some(rewrite) = event.get("rewrite").filter(|rewrite| rewrite.is_object()) {
            let diagnostic = json!({ "type": "pi_messages_rewrite", "timestamp": self.output.timestamp, "details": rewrite.clone() });
            self.output.diagnostics.get_or_insert_with(Vec::new).push(diagnostic);
        }
        Ok(())
    }

    fn tool_call(&mut self, index: usize, call: ToolCall) {
        self.start(index, Content::ToolCall(call));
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
        self.finished
    }

    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        let data = frame.data.trim();
        if self.finished || data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let event = aiden_json::parse(data).map_err(|error| error.to_string())?;
        let kind = text(&event, "type").unwrap_or_default();
        let block_event =
            matches!(kind.split_once('_'), Some(("text" | "thinking" | "toolcall", "start" | "delta" | "end")));
        let named = block_event || event.get("contentIndex").is_some();
        let content_index = if named { self.content_index(&event, kind)? } else { 0 };
        let delta = || owned(&event, "delta").unwrap_or_default();
        let content = || owned(&event, "content").unwrap_or_default();
        match kind {
            "done" => {
                self.terminal(&event)?;
                let reason = event.get("reason").cloned().and_then(|reason| aiden_json::from_value(reason).ok());
                self.output.stop_reason = reason.unwrap_or(StopReason::Stop);
                let (reason, message) = (self.output.stop_reason, self.output.clone());
                events.push(AssistantMessageEvent::Done { reason, message });
            }
            "error" => {
                self.terminal(&event)?;
                let message = owned(&event, "errorMessage").unwrap_or_default();
                let aborted = text(&event, "reason") == Some("aborted");
                events.push(error_event(self, message, aborted));
            }
            "text_start" => {
                self.start(content_index, Content::text(""));
                events.push(AssistantMessageEvent::TextStart { content_index });
            }
            "text_delta" => {
                let delta = delta();
                if let Some(Content::Text(block)) = self.output.content.get_mut(content_index) {
                    block.text.push_str(&delta);
                }
                events.push(AssistantMessageEvent::TextDelta { content_index, delta });
            }
            "text_end" => {
                let block = TextContent { text: content(), text_signature: owned(&event, "contentSignature") };
                self.start(content_index, Content::Text(block));
                events.push(AssistantMessageEvent::TextEnd { content_index, content: content() });
            }
            "thinking_start" => {
                let block = ThinkingContent { thinking: String::new(), thinking_signature: None, redacted: None };
                self.start(content_index, Content::Thinking(block));
                events.push(AssistantMessageEvent::ThinkingStart { content_index });
            }
            "thinking_delta" => {
                let delta = delta();
                if let Some(Content::Thinking(block)) = self.output.content.get_mut(content_index) {
                    block.thinking.push_str(&delta);
                }
                events.push(AssistantMessageEvent::ThinkingDelta { content_index, delta });
            }
            "thinking_end" => {
                let block = ThinkingContent {
                    thinking: content(),
                    thinking_signature: owned(&event, "contentSignature"),
                    redacted: event.get("redacted").and_then(Value::as_bool),
                };
                self.start(content_index, Content::Thinking(block));
                events.push(AssistantMessageEvent::ThinkingEnd { content_index, content: content() });
            }
            "toolcall_start" => {
                let partial = ToolCall {
                    id: owned(&event, "id").unwrap_or_default(),
                    name: owned(&event, "toolName").unwrap_or_default(),
                    ..tool_call_block(&[], 0)
                };
                self.tool_call(content_index, partial.clone());
                self.arguments.insert(content_index, ToolCallArgumentsStream::default());
                events.push(AssistantMessageEvent::ToolcallStart { content_index, partial });
            }
            "toolcall_delta" => {
                let delta = delta();
                let arguments = self.arguments.get_mut(&content_index).map(|arguments| arguments.append(&delta));
                if let (Some(arguments), Some(Content::ToolCall(call))) =
                    (arguments, self.output.content.get_mut(content_index))
                {
                    call.arguments = arguments;
                }
                let partial = tool_call_block(&self.output.content, content_index);
                events.push(AssistantMessageEvent::ToolcallDelta { content_index, delta, partial });
            }
            "toolcall_end" => {
                let whole = event.get("toolCall").cloned().unwrap_or(Value::Null);
                let tool_call: ToolCall = aiden_json::from_value(whole)
                    .map_err(|error| format!("Invalid toolCall in pi-messages event: {error}"))?;
                self.arguments.remove(&content_index);
                self.tool_call(content_index, tool_call.clone());
                events.push(AssistantMessageEvent::ToolcallEnd { content_index, tool_call });
            }
            _ => {}
        }
        Ok(())
    }

    fn end(&mut self, _: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        Err(format!("{} stream ended without a terminal event", self.output.provider))
    }

    fn failure_message(&mut self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => {
                let parsed = aiden_json::parse(body).ok();
                let error = parsed.as_ref().and_then(|parsed| parsed.get("error"));
                let message = error.and_then(|error| owned(error, "message"));
                let message = message.unwrap_or_else(|| truncate_error_text(body, MAX_ERROR_BODY_CHARS));
                let code = error.and_then(|error| text(error, "code")).map(|code| format!(" ({code})"));
                let reason = ureq::http::StatusCode::from_u16(*status).ok();
                let reason = reason.and_then(|status| status.canonical_reason()).unwrap_or_default();
                format!("{status} {reason}: {message}{}", code.unwrap_or_default())
            }
            RequestFailure::Connection(detail) if detail.is_empty() => "fetch failed".to_owned(),
            RequestFailure::Connection(detail) => format!("fetch failed: {detail}"),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }
}
