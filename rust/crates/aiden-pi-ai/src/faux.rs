//! `providers/faux.js`: a scripted in-process provider for tests.
//!
//! Differences from pi: chunk sizes are fixed (`token_size * 4` characters, pi picks a random
//! size between 3 and 5 tokens) and nothing is paced, so a run is deterministic. Usage
//! estimates and prompt-cache simulation are not ported.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use aiden_json::Value;

use crate::event::{AbortHandle, AssistantMessageEvent};
use crate::streaming_json::ToolCallArgumentsStream;
use crate::types::{
    AssistantMessage, Content, Model, ModelCost, StopReason, TextContent, ThinkingContent, ToolCall, Usage,
};

pub const FAUX_API: &str = "faux";
pub const FAUX_PROVIDER: &str = "faux";
pub const FAUX_MODEL_ID: &str = "faux-1";
pub const FAUX_MODEL_NAME: &str = "Faux Model";
pub const FAUX_BASE_URL: &str = "http://localhost:0";
/// pi's minimum chunk size in tokens; this port always uses it.
pub const FAUX_TOKEN_SIZE: usize = 3;

/// The faux model.
pub fn faux_model() -> Model {
    Model {
        id: FAUX_MODEL_ID.to_owned(),
        name: FAUX_MODEL_NAME.to_owned(),
        api: FAUX_API.to_owned(),
        provider: FAUX_PROVIDER.to_owned(),
        base_url: FAUX_BASE_URL.to_owned(),
        reasoning: false,
        input: vec!["text".to_owned(), "image".to_owned()],
        cost: ModelCost::default(),
        context_window: 128_000.0,
        max_tokens: 16_384.0,
        ..Model::default()
    }
}

/// `fauxText(text)`.
pub fn faux_text(text: &str) -> Content {
    Content::Text(TextContent { text: text.to_owned(), text_signature: None })
}

/// `fauxThinking(thinking)`.
pub fn faux_thinking(thinking: &str) -> Content {
    Content::Thinking(ThinkingContent { thinking: thinking.to_owned(), thinking_signature: None, redacted: None })
}

/// `fauxToolCall(name, arguments, { id })`.
pub fn faux_tool_call(id: &str, name: &str, arguments: aiden_json::Object) -> Content {
    Content::ToolCall(ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })
}

/// `fauxAssistantMessage(content, { stopReason, timestamp })`.
pub fn faux_assistant_message(content: Vec<Content>, stop_reason: StopReason, timestamp: f64) -> AssistantMessage {
    AssistantMessage { content, stop_reason, timestamp, ..AssistantMessage::pending(&faux_model(), timestamp) }
}

fn split(text: &str) -> Vec<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let size = (FAUX_TOKEN_SIZE * 4).max(1);
    if units.is_empty() {
        return vec![String::new()];
    }
    units.chunks(size).map(String::from_utf16_lossy).collect()
}

fn aborted(partial: &AssistantMessage, now: f64) -> AssistantMessageEvent {
    let mut message = partial.clone();
    message.stop_reason = StopReason::Aborted;
    message.error_message = Some("Request was aborted".to_owned());
    message.timestamp = now;
    AssistantMessageEvent::Error { reason: StopReason::Aborted, error: message }
}

/// `streamWithDeltas(message)`: the events a scripted reply streams as.
pub fn stream_reply(message: &AssistantMessage, abort: &AbortHandle, now: f64) -> Vec<AssistantMessageEvent> {
    let mut partial = AssistantMessage { content: Vec::new(), stop_reason: StopReason::Pending, ..message.clone() };
    if abort.is_aborted() {
        return vec![aborted(&partial, now)];
    }
    let mut events = vec![AssistantMessageEvent::Start];
    for (index, block) in message.content.iter().enumerate() {
        match block {
            Content::Thinking(t) => {
                partial.content.push(faux_thinking(""));
                events.push(AssistantMessageEvent::ThinkingStart { content_index: index });
                for chunk in split(&t.thinking) {
                    if abort.is_aborted() {
                        events.push(aborted(&partial, now));
                        return events;
                    }
                    if let Some(Content::Thinking(p)) = partial.content.get_mut(index) {
                        p.thinking.push_str(&chunk);
                    }
                    events.push(AssistantMessageEvent::ThinkingDelta { content_index: index, delta: chunk });
                }
                events.push(AssistantMessageEvent::ThinkingEnd { content_index: index, content: t.thinking.clone() });
            }
            Content::Text(t) => {
                partial.content.push(faux_text(""));
                events.push(AssistantMessageEvent::TextStart { content_index: index });
                for chunk in split(&t.text) {
                    if abort.is_aborted() {
                        events.push(aborted(&partial, now));
                        return events;
                    }
                    if let Some(Content::Text(p)) = partial.content.get_mut(index) {
                        p.text.push_str(&chunk);
                    }
                    events.push(AssistantMessageEvent::TextDelta { content_index: index, delta: chunk });
                }
                events.push(AssistantMessageEvent::TextEnd { content_index: index, content: t.text.clone() });
            }
            Content::ToolCall(call) => {
                partial.content.push(faux_tool_call(&call.id, &call.name, aiden_json::Object::new()));
                events.push(AssistantMessageEvent::ToolcallStart {
                    content_index: index,
                    partial: crate::event::tool_call_block(&partial.content, index),
                });
                let mut args = ToolCallArgumentsStream::default();
                for chunk in split(&aiden_json::to_string(&Value::Object(call.arguments.clone()))) {
                    if abort.is_aborted() {
                        events.push(aborted(&partial, now));
                        return events;
                    }
                    let partial_args = args.append(&chunk);
                    if let Some(Content::ToolCall(p)) = partial.content.get_mut(index) {
                        p.arguments = partial_args;
                    }
                    events.push(AssistantMessageEvent::ToolcallDelta {
                        content_index: index,
                        delta: chunk,
                        partial: crate::event::tool_call_block(&partial.content, index),
                    });
                }
                events.push(AssistantMessageEvent::ToolcallEnd { content_index: index, tool_call: call.clone() });
            }
            Content::Image(_) => {}
        }
    }
    match message.stop_reason {
        StopReason::Pending => {
            let mut error = AssistantMessage::pending(&faux_model(), now);
            error.stop_reason = StopReason::Error;
            error.error_message = Some("Faux response ended without a stop reason".to_owned());
            error.usage = Usage::default();
            events.push(AssistantMessageEvent::Error { reason: StopReason::Error, error });
        }
        StopReason::Error | StopReason::Aborted => {
            events.push(AssistantMessageEvent::Error { reason: message.stop_reason, error: message.clone() });
        }
        reason => events.push(AssistantMessageEvent::Done { reason, message: message.clone() }),
    }
    events
}

/// A queue of scripted replies (`createFauxCore().setResponses`).
#[derive(Debug, Clone, Default)]
pub struct FauxProvider {
    responses: Arc<Mutex<VecDeque<AssistantMessage>>>,
}

impl FauxProvider {
    /// An empty provider.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the queued replies.
    pub fn set_responses(&self, responses: Vec<AssistantMessage>) {
        if let Ok(mut queue) = self.responses.lock() {
            *queue = responses.into();
        }
    }

    /// Append a reply.
    pub fn push_response(&self, response: AssistantMessage) {
        if let Ok(mut queue) = self.responses.lock() {
            queue.push_back(response);
        }
    }

    /// How many replies remain.
    pub fn pending(&self) -> usize {
        self.responses.lock().map(|q| q.len()).unwrap_or(0)
    }

    /// Stream the next reply, or pi's error when the queue is empty.
    pub fn stream(&self, model: &Model, abort: &AbortHandle, now: f64) -> Vec<AssistantMessageEvent> {
        let next = self.responses.lock().ok().and_then(|mut q| q.pop_front());
        match next {
            Some(mut message) => {
                message.api = model.api.clone();
                message.provider = model.provider.clone();
                message.model = model.id.clone();
                stream_reply(&message, abort, now)
            }
            None => {
                let mut error = AssistantMessage::pending(model, now);
                error.stop_reason = StopReason::Error;
                error.error_message = Some("No more faux responses queued".to_owned());
                vec![AssistantMessageEvent::Error { reason: StopReason::Error, error }]
            }
        }
    }
}
