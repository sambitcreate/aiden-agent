//! The wire protocols. Each has a pure `build_request` and a pure stream parser; the
//! [`ProtocolStream`] trait lets [`crate::transport`] and the goldens drive any of them.

use std::sync::Arc;
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_shared::redaction::redact_registered_secrets;

use crate::aws::event_stream::{EventMessage, EventStreamDecoder};
use crate::error::RequestFailure;
use crate::event::AssistantMessageEvent;
use crate::models::clamp_thinking_level;
use crate::sse::SseFrame;
use crate::types::{
    AssistantMessage, CacheRetention, Content, Message, MessageContent, Model, SimpleStreamOptions, StopReason,
};

pub mod anthropic_messages;
pub mod azure_openai_responses;
pub mod bedrock_converse_stream;
pub mod google_generative_ai;
pub mod google_vertex;
pub mod mistral_conversations;
pub mod openai_codex_responses;
pub mod openai_completions;
pub mod openai_responses;
pub mod pi_messages;

/// A request ready to send: `POST url` with `headers` and a JSON `body`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub url: String,
    /// Lower-cased names, later sources already merged over earlier ones.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpRequest {
    /// The value of header `name` (lower-case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// Case-insensitive header merge, later sources winning and `None` deleting (the SDKs'
/// `buildHeaders`).
#[derive(Debug, Clone, Default)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    /// Set or delete `name`.
    pub fn set(&mut self, name: &str, value: Option<&str>) {
        let lower = name.to_ascii_lowercase();
        match value {
            Some(v) => {
                if let Some(slot) = self.0.iter_mut().find(|(n, _)| *n == lower) {
                    slot.1 = v.to_owned();
                } else {
                    self.0.push((lower, v.to_owned()));
                }
            }
            None => self.0.retain(|(n, _)| *n != lower),
        }
    }

    /// Merge a JSON header record (`model.headers`).
    pub fn merge_object(&mut self, headers: Option<&Object>) {
        for (name, value) in headers.into_iter().flatten() {
            self.set(name, value.as_str());
        }
    }

    /// Merge option headers (`None` deletes).
    pub fn merge_options(&mut self, headers: &[(String, Option<String>)]) {
        for (name, value) in headers {
            self.set(name, value.as_deref());
        }
    }

    /// The merged list.
    pub fn into_vec(self) -> Vec<(String, String)> {
        self.0
    }
}

/// `hasHeader(headers, name)` over option headers: present with a non-blank value.
pub fn has_option_header(headers: &[(String, Option<String>)], name: &str) -> bool {
    headers.iter().any(|(n, v)| n.eq_ignore_ascii_case(name) && v.as_deref().is_some_and(|v| !v.trim().is_empty()))
}

/// The default `User-Agent` (`formatUserAgent` "detailed" mode); runtime-specific in pi.
pub fn default_user_agent() -> String {
    format!("pi/{} (aiden-rust)", crate::PI_AI_VERSION)
}

/// `buildCopilotDynamicHeaders`: Copilot bills by who started the request, and needs to be told
/// about images. Every protocol that Copilot models use sends them.
pub(crate) fn set_copilot_headers(headers: &mut Headers, model: &Model, messages: &[Message]) {
    if model.provider != "github-copilot" {
        return;
    }
    let started_by_user = messages.last().is_none_or(|message| matches!(message, Message::User(_)));
    headers.set("x-initiator", Some(if started_by_user { "user" } else { "agent" }));
    headers.set("openai-intent", Some("conversation-edits"));
    let is_image = |content: &Content| matches!(content, Content::Image(_));
    let has_images = messages.iter().any(|message| match message {
        Message::User(user) => matches!(&user.content, MessageContent::Blocks(blocks) if blocks.iter().any(is_image)),
        Message::ToolResult(result) => result.content.iter().any(is_image),
        Message::System(_) | Message::Assistant(_) => false,
    });
    if has_images {
        headers.set("copilot-vision-request", Some("true"));
    }
}

/// `resolveCacheRetention(cacheRetention, env)` without the `PI_CACHE_RETENTION` env read.
pub fn resolve_cache_retention(options: &SimpleStreamOptions) -> CacheRetention {
    options.cache_retention.unwrap_or(CacheRetention::Short)
}

/// `clampThinkingLevel` of the requested reasoning, `None` for off or absent.
pub fn reasoning_effort(model: &Model, options: &SimpleStreamOptions) -> Option<String> {
    let requested = options.reasoning.as_deref()?;
    let clamped = clamp_thinking_level(model, requested);
    (clamped != "off").then(|| clamped.to_owned())
}

/// `model.thinkingLevelMap?.[level] ?? level` as a JSON value (a mapped `null` falls back too).
pub fn mapped_effort(model: &Model, level: &str) -> Value {
    match model.thinking_map(level) {
        Some(v) if !v.is_null() => v.clone(),
        _ => Value::from(level),
    }
}

/// Serialize a request body the way `JSON.stringify` does.
pub fn body_text(body: &Object) -> String {
    aiden_json::to_string(&Value::Object(body.clone()))
}

/// Finishes a request at the moment it is sent, once every hook has seen it: the headers to add, such
/// as a signature. It can ask a service for them, so it runs where the request is sent.
pub type Authorizer = Arc<dyn Fn(&HttpRequest) -> Result<Vec<(String, String)>, String> + Send + Sync>;

/// How the messages of a response body are told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// Server-sent events. The driver announces the answer as soon as there is a response.
    Sse,
    /// AWS's binary messages. The protocol announces the answer itself.
    AwsEventStream,
}

/// What a protocol parser needs from the driver.
pub trait ProtocolStream: Send {
    /// The message being built.
    fn output(&self) -> &AssistantMessage;
    /// Mutable access for the driver's error path.
    fn output_mut(&mut self) -> &mut AssistantMessage;
    /// Whether the SSE body's trailing event without a blank line counts.
    fn flush_trailing_event(&self) -> bool;
    /// How the body is written.
    fn framing(&self) -> Framing {
        Framing::Sse
    }
    /// What a request still needs when it is sent.
    fn authorizer(&self) -> Option<Authorizer> {
        None
    }
    /// The status and the headers (lower-case names) of the response, before its body.
    fn response_head(&mut self, _status: u16, _headers: &[(String, String)]) {}
    /// Handle one message of [`Framing::AwsEventStream`]; `Err` like [`Self::frame`].
    fn aws_message(&mut self, _: &EventMessage, _: &mut Vec<AssistantMessageEvent>) -> Result<(), String> {
        Ok(())
    }
    /// The response's terminal event arrived: the rest of the body is not read.
    fn finished(&self) -> bool {
        false
    }
    /// The `errorMessage` of a request aborted before its body started.
    fn abort_message(&self) -> &'static str {
        "Request was aborted."
    }
    /// How long the response headers may take, and what the turn says when they take longer.
    fn header_timeout(&self) -> Option<(Duration, String)> {
        None
    }
    /// Handle one frame; `Err` is the thrown error's message.
    fn frame(&mut self, frame: &SseFrame, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String>;
    /// The body ended: close blocks and validate (`Err` like `frame`).
    fn end(&mut self, events: &mut Vec<AssistantMessageEvent>) -> Result<(), String>;
    /// The `errorMessage` for a failure before or outside the stream.
    fn failure_message(&mut self, failure: &RequestFailure) -> String;
    /// Hook for the error path (`applyStreamedReasoningDetails`).
    fn before_error(&mut self, _aborted: bool) {}
}

/// Finish a stream that failed: pi's `catch` block.
pub fn error_event(stream: &mut dyn ProtocolStream, message: String, aborted: bool) -> AssistantMessageEvent {
    stream.before_error(aborted);
    let output = stream.output_mut();
    output.stop_reason = if aborted { StopReason::Aborted } else { StopReason::Error };
    // Provider text may repeat the key that was sent; `transport` masks an error page before it is cut.
    output.error_message = Some(redact_registered_secrets(&message, "[redacted]"));
    AssistantMessageEvent::Error { reason: output.stop_reason, error: output.clone() }
}

enum Decoder {
    Sse(crate::sse::SseDecoder),
    Aws(EventStreamDecoder),
}

impl Decoder {
    fn of(stream: &dyn ProtocolStream) -> Self {
        match stream.framing() {
            Framing::Sse => Self::Sse(crate::sse::SseDecoder::new()),
            Framing::AwsEventStream => Self::Aws(EventStreamDecoder::default()),
        }
    }

    /// Hands what `bytes` complete to the parser, and its events on at once.
    fn push(
        &mut self,
        bytes: &[u8],
        stream: &mut dyn ProtocolStream,
        events: &mut Vec<AssistantMessageEvent>,
        sink: &mut dyn FnMut(AssistantMessageEvent),
    ) -> Result<(), String> {
        match self {
            Self::Sse(decoder) => sse_frames(decoder.push(bytes), stream, events, sink),
            Self::Aws(decoder) => {
                decoder.push(bytes);
                while let Some(message) = decoder.next_message()? {
                    let result = stream.aws_message(&message, events);
                    events.drain(..).for_each(&mut *sink);
                    result?;
                }
                Ok(())
            }
        }
    }

    /// The body ended.
    fn finish(
        &mut self,
        stream: &mut dyn ProtocolStream,
        events: &mut Vec<AssistantMessageEvent>,
        sink: &mut dyn FnMut(AssistantMessageEvent),
    ) -> Result<(), String> {
        match self {
            Self::Sse(decoder) => sse_frames(decoder.finish(stream.flush_trailing_event()), stream, events, sink),
            Self::Aws(decoder) => decoder.finish(),
        }
    }
}

fn sse_frames(
    frames: Vec<SseFrame>,
    stream: &mut dyn ProtocolStream,
    events: &mut Vec<AssistantMessageEvent>,
    sink: &mut dyn FnMut(AssistantMessageEvent),
) -> Result<(), String> {
    for frame in frames {
        let result = stream.frame(&frame, events);
        events.drain(..).for_each(&mut *sink);
        result?;
    }
    Ok(())
}

/// Drive a parser over a 2xx response body arriving in `chunks`, the way pi's `stream()` does
/// after the response starts: `start`, the parsed events, then `done` or `error`.
pub fn drive_body(
    stream: &mut dyn ProtocolStream,
    chunks: impl IntoIterator<Item = Result<Vec<u8>, RequestFailure>>,
    aborted: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(AssistantMessageEvent),
) {
    let mut decoder = Decoder::of(stream);
    if matches!(decoder, Decoder::Sse(_)) {
        sink(AssistantMessageEvent::Start);
    }
    let mut events = Vec::new();
    let fail = |stream: &mut dyn ProtocolStream, message: String, sink: &mut dyn FnMut(AssistantMessageEvent)| {
        let is_aborted = aborted();
        let message = if is_aborted { "Request was aborted".to_owned() } else { message };
        sink(error_event(stream, message, is_aborted));
    };
    for chunk in chunks {
        if aborted() {
            fail(stream, "Request was aborted".to_owned(), sink);
            return;
        }
        let bytes = match chunk {
            Ok(bytes) => bytes,
            Err(failure) => {
                let message = stream.failure_message(&failure);
                fail(stream, message, sink);
                return;
            }
        };
        if let Err(message) = decoder.push(&bytes, stream, &mut events, sink) {
            fail(stream, message, sink);
            return;
        }
        if stream.finished() {
            break;
        }
    }
    if let Err(message) = decoder.finish(stream, &mut events, sink) {
        fail(stream, message, sink);
        return;
    }
    if aborted() {
        fail(stream, "Request was aborted".to_owned(), sink);
        return;
    }
    let result = stream.end(&mut events);
    for event in events.drain(..) {
        sink(event);
    }
    if let Err(message) = result {
        fail(stream, message, sink);
    }
}

/// [`drive_body`] over complete chunks, collecting the events (goldens and tests).
pub fn run_body<'a>(
    stream: &mut dyn ProtocolStream,
    chunks: impl IntoIterator<Item = &'a [u8]>,
    aborted: &dyn Fn() -> bool,
) -> Vec<AssistantMessageEvent> {
    let mut out = Vec::new();
    drive_body(stream, chunks.into_iter().map(|c| Ok(c.to_vec())), aborted, &mut |e| out.push(e));
    out
}

/// The single `error` event of a request that failed before its response started.
pub fn run_failure(stream: &mut dyn ProtocolStream, failure: &RequestFailure, aborted: bool) -> AssistantMessageEvent {
    let message = if aborted { stream.abort_message().to_owned() } else { stream.failure_message(failure) };
    error_event(stream, message, aborted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ImageContent, ToolResultMessage, UserMessage};

    #[test]
    fn copilot_learns_who_started_the_request_and_that_it_carries_images() {
        let sent = |provider: &str, messages: &[Message]| {
            let mut headers = Headers::default();
            let model = Model { provider: provider.to_owned(), ..Model::default() };
            set_copilot_headers(&mut headers, &model, messages);
            headers.into_vec()
        };
        let user = Message::User(UserMessage { content: MessageContent::Text("Look.".to_owned()), timestamp: 1.0 });
        let screenshot = Message::ToolResult(ToolResultMessage {
            tool_call_id: "call_1".to_owned(),
            tool_name: "screenshot".to_owned(),
            content: vec![Content::Image(ImageContent { data: "AA==".to_owned(), mime_type: "image/png".to_owned() })],
            details: None,
            is_error: false,
            timestamp: 2.0,
        });
        let header = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let intent = header("openai-intent", "conversation-edits");
        assert_eq!(
            sent("github-copilot", std::slice::from_ref(&user)),
            [header("x-initiator", "user"), intent.clone()]
        );
        assert_eq!(
            sent("github-copilot", &[user.clone(), screenshot]),
            [header("x-initiator", "agent"), intent, header("copilot-vision-request", "true")]
        );
        assert!(sent("openai", &[user]).is_empty());
    }
}
