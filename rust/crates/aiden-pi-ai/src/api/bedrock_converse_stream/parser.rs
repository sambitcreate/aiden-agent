//! The events of a Converse stream, and what an error of Bedrock's says.

use std::collections::BTreeMap;

use aiden_json::{Object, Value};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::super::{Authorizer, Framing, ProtocolStream};
use crate::aws::event_stream::EventMessage;
use crate::error::{MAX_PROVIDER_ERROR_BODY_CHARS, RequestFailure, connection_error, truncate_error_text};
use crate::event::{AssistantMessageEvent, tool_call_block};
use crate::models::calculate_cost;
use crate::sse::SseFrame;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::types::{AssistantMessage, Content, Model, StopReason, ThinkingContent, ToolCall};

/// What the Anthropic protocol shows for hidden thinking.
const REDACTED_THINKING_PLACEHOLDER: &str = "[Reasoning redacted]";
const DATA_RETENTION_DOCS_URL: &str = "https://docs.aws.amazon.com/bedrock/latest/userguide/data-retention.html";
/// A longer value of a header is not the id it should be.
const MAX_DIAGNOSTIC_VALUE_CHARS: usize = 200;
const REQUEST_ID_HEADERS: [&str; 3] = ["x-amzn-requestid", "x-amzn-request-id", "x-amz-request-id"];

/// The words that the retry rules and a person know for the errors of Bedrock's own.
const ERROR_PREFIXES: [(&str, &str); 5] = [
    ("InternalServerException", "Internal server error"),
    ("ModelStreamErrorException", "Model stream error"),
    ("ValidationException", "Validation error"),
    ("ThrottlingException", "Throttling error"),
    ("ServiceUnavailableException", "Service unavailable"),
];

#[derive(Debug)]
struct Open {
    content_index: usize,
    arguments: Option<ToolCallArgumentsStream>,
    /// Pieces of hidden reasoning, until the block ends.
    redacted: Vec<u8>,
}

/// The stream parser.
pub struct Parser {
    model: Model,
    output: AssistantMessage,
    open: BTreeMap<i64, Open>,
    authorizer: Option<Authorizer>,
    /// `x-amzn-errortype` of the answer.
    error_type: Option<String>,
    request_id: Option<String>,
    /// What is known of the error, for `bedrock_response_failure`.
    status: Option<u16>,
    error_code: Option<String>,
}

impl Parser {
    /// A parser for `model`, stamping the message with `timestamp` (`Date.now()`).
    pub(super) fn new(model: &Model, timestamp: f64, authorizer: Option<Authorizer>) -> Self {
        Self {
            model: model.clone(),
            output: AssistantMessage::pending(model, timestamp),
            open: BTreeMap::new(),
            authorizer,
            error_type: None,
            request_id: None,
            status: None,
            error_code: None,
        }
    }

    fn start_block(&mut self, event: &Value, events: &mut Vec<AssistantMessageEvent>) {
        let Some(tool) = event.get("start").and_then(|start| start.get("toolUse")) else { return };
        let text = |name: &str| tool.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        self.output.content.push(Content::ToolCall(ToolCall {
            id: text("toolUseId"),
            name: text("name"),
            arguments: Object::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        }));
        let content_index = self.output.content.len() - 1;
        let open = Open { content_index, arguments: Some(ToolCallArgumentsStream::default()), redacted: Vec::new() };
        self.open.insert(block_index(event), open);
        let partial = tool_call_block(&self.output.content, content_index);
        events.push(AssistantMessageEvent::ToolcallStart { content_index, partial });
    }

    /// The block of `event`, or `new` for the first piece of one: only a tool call is announced.
    fn block(&mut self, event: &Value, new: Content) -> (usize, bool) {
        let index = block_index(event);
        if let Some(open) = self.open.get(&index) {
            return (open.content_index, false);
        }
        self.output.content.push(new);
        let content_index = self.output.content.len() - 1;
        self.open.insert(index, Open { content_index, arguments: None, redacted: Vec::new() });
        (content_index, true)
    }

    fn delta(&mut self, event: &Value, events: &mut Vec<AssistantMessageEvent>) {
        let Some(delta) = event.get("delta") else { return };
        if let Some(text) = delta.get("text").and_then(Value::as_str) {
            let (content_index, new) = self.block(event, Content::text(""));
            if new {
                events.push(AssistantMessageEvent::TextStart { content_index });
            }
            if let Some(Content::Text(block)) = self.output.content.get_mut(content_index) {
                block.text.push_str(text);
                events.push(AssistantMessageEvent::TextDelta { content_index, delta: text.to_owned() });
            }
        } else if let Some(tool) = delta.get("toolUse") {
            let Some(open) = self.open.get_mut(&block_index(event)) else { return };
            let Some(arguments) = &mut open.arguments else { return };
            let input = tool.get("input").and_then(Value::as_str).unwrap_or_default();
            let content_index = open.content_index;
            if let Some(Content::ToolCall(block)) = self.output.content.get_mut(content_index) {
                block.arguments = arguments.append(input);
            }
            let partial = tool_call_block(&self.output.content, content_index);
            events.push(AssistantMessageEvent::ToolcallDelta { content_index, delta: input.to_owned(), partial });
        } else if let Some(reasoning) = delta.get("reasoningContent") {
            self.reasoning(event, reasoning, events);
        }
    }

    fn reasoning(&mut self, event: &Value, reasoning: &Value, events: &mut Vec<AssistantMessageEvent>) {
        let empty =
            ThinkingContent { thinking: String::new(), thinking_signature: Some(String::new()), redacted: None };
        let (content_index, new) = self.block(event, Content::Thinking(empty));
        if new {
            events.push(AssistantMessageEvent::ThinkingStart { content_index });
        }
        let Some(Content::Thinking(block)) = self.output.content.get_mut(content_index) else { return };
        let mut say = |block: &mut ThinkingContent, delta: &str| {
            block.thinking.push_str(delta);
            events.push(AssistantMessageEvent::ThinkingDelta { content_index, delta: delta.to_owned() });
        };
        let part = |name: &str| reasoning.get(name).and_then(Value::as_str).filter(|text| !text.is_empty());
        if let Some(text) = part("text") {
            say(block, text);
        }
        // A signature or a hidden payload, never both: one would spoil the other.
        if let Some(signature) = part("signature").filter(|_| block.redacted != Some(true)) {
            block.thinking_signature.get_or_insert_default().push_str(signature);
        }
        let hidden = part("redactedContent").and_then(|content| STANDARD.decode(content).ok());
        if let Some(hidden) = hidden.filter(|hidden| !hidden.is_empty()) {
            if block.redacted != Some(true) {
                block.redacted = Some(true);
                block.thinking_signature = Some(String::new());
                say(block, REDACTED_THINKING_PLACEHOLDER);
            }
            if let Some(open) = self.open.get_mut(&block_index(event)) {
                open.redacted.extend(hidden);
            }
        }
    }

    /// Hidden reasoning goes back with the next request as one piece.
    fn keep_redacted(&mut self, open: &Open) {
        if let Some(Content::Thinking(block)) = self.output.content.get_mut(open.content_index)
            && !open.redacted.is_empty()
        {
            block.thinking_signature = Some(STANDARD.encode(&open.redacted));
        }
    }

    fn keep_all_redacted(&mut self) {
        for open in std::mem::take(&mut self.open).into_values() {
            self.keep_redacted(&open);
        }
    }

    fn stop_block(&mut self, event: &Value, events: &mut Vec<AssistantMessageEvent>) {
        let Some(open) = self.open.remove(&block_index(event)) else { return };
        self.keep_redacted(&open);
        let content_index = open.content_index;
        match self.output.content.get_mut(content_index) {
            Some(Content::Text(text)) => {
                events.push(AssistantMessageEvent::TextEnd { content_index, content: text.text.clone() });
            }
            Some(Content::Thinking(thinking)) => {
                events.push(AssistantMessageEvent::ThinkingEnd { content_index, content: thinking.thinking.clone() });
            }
            Some(Content::ToolCall(call)) => {
                if let Some(arguments) = open.arguments {
                    (call.arguments, call.arguments_error) = arguments.finish();
                }
                events.push(AssistantMessageEvent::ToolcallEnd { content_index, tool_call: call.clone() });
            }
            Some(Content::Image(_)) | None => {}
        }
    }

    fn usage(&mut self, usage: &Value) {
        let count = |name: &str| usage.get(name).and_then(Value::as_f64).unwrap_or(0.0);
        let counted = &mut self.output.usage;
        counted.input = count("inputTokens");
        counted.output = count("outputTokens");
        counted.cache_read = count("cacheReadInputTokens");
        counted.cache_write = count("cacheWriteInputTokens");
        counted.cache_write_1h = usage.get("cacheDetails").and_then(Value::as_array).map(|details| {
            let hour = details.iter().filter(|detail| detail.get("ttl").and_then(Value::as_str) == Some("1h"));
            hour.filter_map(|detail| detail.get("inputTokens").and_then(Value::as_f64)).sum()
        });
        let total = count("totalTokens");
        counted.total_tokens = if total == 0.0 { counted.input + counted.output } else { total };
        calculate_cost(&self.model, counted);
    }

    fn message_stop(&mut self, event: &Value) {
        let reason = event.get("stopReason").and_then(Value::as_str).filter(|reason| !reason.is_empty());
        self.output.raw_stop_reason = reason.map(str::to_owned);
        self.output.stop_reason = match reason {
            Some("end_turn" | "stop_sequence") => StopReason::Stop,
            Some("max_tokens" | "model_context_window_exceeded") => StopReason::Length,
            Some("tool_use") => StopReason::ToolUse,
            other => {
                if let Some(other) = other {
                    self.output.error_message = Some(format!("Provider stopped with: {other}"));
                }
                StopReason::Error
            }
        };
    }

    /// `formatBedrockError`: `code` is the name of an error that the service has a type for.
    fn error_text(&mut self, code: Option<&str>, text: String) -> String {
        if let Some(code) = code.filter(|code| code.ends_with("Exception")) {
            self.error_code = diagnostic_value(code);
        }
        let hint = if text.to_lowercase().contains("data retention mode") {
            format!(" See {DATA_RETENTION_DOCS_URL} for supported data retention modes.")
        } else {
            String::new()
        };
        let known = |code: &str| ERROR_PREFIXES.iter().find(|(name, _)| *name == code).map(|(_, prefix)| *prefix);
        match code {
            Some(code) => format!("{}: {text}{hint}", known(code).unwrap_or(code)),
            None => format!("{text}{hint}"),
        }
    }

    /// An error in the middle of the stream.
    fn exception(&mut self, message: &EventMessage) -> String {
        if message.header(":message-type") == "error" {
            let said = message.header(":error-message");
            return self.error_text(None, if said.is_empty() { "UnknownError".to_owned() } else { said.to_owned() });
        }
        let kind = message.header(":exception-type");
        let mut name = kind.to_owned();
        if let Some(first) = name.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let payload = String::from_utf8_lossy(&message.payload).into_owned();
        if ERROR_PREFIXES.iter().any(|(known, _)| *known == name) {
            let body = aiden_json::parse(&payload).unwrap_or_default();
            return self.error_text(Some(&name), said(&body).unwrap_or("Unknown").to_owned());
        }
        self.error_code = diagnostic_value(kind).filter(|kind| kind.ends_with("Exception"));
        self.error_text(None, payload)
    }

    fn http_error(&mut self, status: u16, body: &str) -> String {
        self.status = Some(status);
        let parsed = aiden_json::parse(body).unwrap_or_default();
        let member = |name: &str| parsed.get(name).and_then(Value::as_str);
        let code = self.error_type.clone().or_else(|| member("code").or(member("__type")).map(str::to_owned));
        let code = code.map(|code| error_code(&code)).filter(|code| !code.is_empty());
        let text = said(&parsed).map(str::to_owned).unwrap_or_else(|| {
            // An answer that is not Bedrock's own, such as one of a gateway in between. The SDK
            // says that it is not JSON, or "UnknownError"; the status and the text say more.
            let body = body.trim();
            let reason = ureq::http::StatusCode::from_u16(status).ok().and_then(|code| code.canonical_reason());
            let said = if body.is_empty() {
                reason.unwrap_or("no body").to_owned()
            } else {
                truncate_error_text(body, MAX_PROVIDER_ERROR_BODY_CHARS)
            };
            format!("{status}: {said}")
        });
        self.error_text(code.as_deref(), text)
    }
}

/// `contentBlockIndex`.
fn block_index(event: &Value) -> i64 {
    event.get("contentBlockIndex").and_then(Value::as_f64).unwrap_or(0.0) as i64
}

fn said(body: &Value) -> Option<&str> {
    let text = |name: &str| body.get(name).and_then(Value::as_str).filter(|text| !text.is_empty());
    text("message").or_else(|| text("Message"))
}

/// `sanitizeErrorCode`: `com.amazon#ValidationException:http://…` names one error.
fn error_code(raw: &str) -> String {
    let code = raw.split([',', ':']).next().unwrap_or_default();
    code.rsplit('#').next().unwrap_or_default().trim().to_owned()
}

fn diagnostic_value(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.chars().count() <= MAX_DIAGNOSTIC_VALUE_CHARS).then(|| value.to_owned())
}

impl ProtocolStream for Parser {
    fn output(&self) -> &AssistantMessage {
        &self.output
    }

    fn output_mut(&mut self) -> &mut AssistantMessage {
        &mut self.output
    }

    fn flush_trailing_event(&self) -> bool {
        false
    }

    fn framing(&self) -> Framing {
        Framing::AwsEventStream
    }

    fn authorizer(&self) -> Option<Authorizer> {
        self.authorizer.clone()
    }

    fn abort_message(&self) -> &'static str {
        "Request aborted"
    }

    fn response_head(&mut self, _status: u16, headers: &[(String, String)]) {
        let header = |name: &str| headers.iter().find(|(found, _)| found == name).map(|(_, value)| value.as_str());
        self.request_id = REQUEST_ID_HEADERS.into_iter().find_map(header).and_then(diagnostic_value);
        self.error_type = header("x-amzn-errortype").map(str::to_owned);
    }

    fn frame(&mut self, _: &SseFrame, _: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        Ok(())
    }

    fn aws_message(&mut self, message: &EventMessage, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        match message.header(":message-type") {
            "event" => {}
            "error" | "exception" => return Err(self.exception(message)),
            _ => return Err(format!("Unrecognizable event type: {}", message.header(":event-type"))),
        }
        let payload = String::from_utf8_lossy(&message.payload);
        let read = || aiden_json::parse(&payload).map_err(|error| error.to_string());
        match message.header(":event-type") {
            "messageStart" => {
                if read()?.get("role").and_then(Value::as_str) != Some("assistant") {
                    return Err("Unexpected assistant message start but got user message start instead".to_owned());
                }
                events.push(AssistantMessageEvent::Start);
            }
            "contentBlockStart" => self.start_block(&read()?, events),
            "contentBlockDelta" => self.delta(&read()?, events),
            "contentBlockStop" => self.stop_block(&read()?, events),
            "messageStop" => self.message_stop(&read()?),
            "metadata" => {
                if let Some(usage) = read()?.get("usage").filter(|usage| usage.is_object()) {
                    self.usage(usage);
                }
            }
            // An event of a later version.
            _ => {}
        }
        Ok(())
    }

    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        match self.output.stop_reason {
            StopReason::Pending => Err("Bedrock stream ended without a stop reason".to_owned()),
            StopReason::Error | StopReason::Aborted => {
                Err(self.output.error_message.clone().unwrap_or_else(|| "An unknown error occurred".to_owned()))
            }
            reason => {
                self.keep_all_redacted();
                events.push(AssistantMessageEvent::Done { reason, message: self.output.clone() });
                Ok(())
            }
        }
    }

    fn failure_message(&mut self, failure: &RequestFailure) -> String {
        match failure {
            RequestFailure::Http { status, body } => self.http_error(*status, body),
            RequestFailure::Connection(detail) => connection_error(detail),
            RequestFailure::Body(detail) | RequestFailure::Local(detail) => detail.clone(),
        }
    }

    fn before_error(&mut self, aborted: bool) {
        self.keep_all_redacted();
        let mut details = Object::new();
        if let Some(status) = self.status {
            details.insert("status", Value::from(f64::from(status)));
        }
        if let Some(code) = &self.error_code {
            details.insert("errorCode", Value::from(code.as_str()));
        }
        if let Some(id) = &self.request_id {
            details.insert("requestId", Value::from(id.as_str()));
        }
        if aborted || details.is_empty() {
            return;
        }
        let mut diagnostic = Object::new();
        diagnostic.insert("type", Value::from("bedrock_response_failure"));
        diagnostic.insert("timestamp", Value::from(self.output.timestamp));
        diagnostic.insert("details", Value::Object(details));
        self.output.diagnostics.get_or_insert_default().push(Value::Object(diagnostic));
    }
}
