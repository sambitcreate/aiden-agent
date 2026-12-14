//! Protocol-correct Pi assistant stream writer for one ACP turn segment (`main/services/acp/pi-events.ts`).

use std::sync::mpsc::{Sender, channel};

use aiden_core::{Clock, SystemClock};
use aiden_json::Object;
use aiden_pi_ai::{
    AbortHandle, AssistantMessage, AssistantMessageEvent, Content, EventStream, Model, StopReason, TextContent,
    ThinkingContent, ToolCall,
};

use crate::errors::error_message;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenKind {
    Text,
    Thinking,
}

pub struct PiEventWriter {
    tx: Sender<AssistantMessageEvent>,
    pub message: AssistantMessage,
    open: Option<(OpenKind, usize)>,
    started: bool,
    terminal: bool,
}

impl PiEventWriter {
    pub fn new(model: &Model, clock: Option<&dyn Clock>) -> (Self, EventStream) {
        let (tx, rx) = channel();
        let abort = AbortHandle::new();
        let now = clock.map_or_else(|| SystemClock::new().now_ms(), Clock::now_ms) as f64;
        let writer =
            Self { tx, message: AssistantMessage::pending(model, now), open: None, started: false, terminal: false };
        (writer, EventStream::new(rx, abort))
    }

    pub fn finished(&self) -> bool {
        self.terminal
    }

    pub fn text(&mut self, delta: &str) {
        if delta.is_empty() || self.terminal {
            return;
        }
        let index = self.ensure_open(OpenKind::Text);
        if let Some(Content::Text(block)) = self.message.content.get_mut(index) {
            block.text.push_str(delta);
            drop(self.tx.send(AssistantMessageEvent::TextDelta { content_index: index, delta: delta.to_owned() }));
        }
    }

    pub fn thinking(&mut self, delta: &str) {
        if delta.is_empty() || self.terminal {
            return;
        }
        let index = self.ensure_open(OpenKind::Thinking);
        if let Some(Content::Thinking(block)) = self.message.content.get_mut(index) {
            block.thinking.push_str(delta);
            self.tx.send(AssistantMessageEvent::ThinkingDelta { content_index: index, delta: delta.to_owned() }).ok();
        }
    }

    pub fn tool_call(&mut self, id: String, name: String, arguments: Object) {
        if self.terminal {
            return;
        }
        self.ensure_started();
        self.close_open();
        let call = ToolCall {
            id,
            name,
            arguments: arguments.clone(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        };
        self.message.content.push(Content::ToolCall(call.clone()));
        let content_index = self.message.content.len() - 1;
        drop(self.tx.send(AssistantMessageEvent::ToolcallStart { content_index, partial: call.clone() }));
        let delta = serde_json::to_string(&arguments).unwrap_or_else(|_| "{}".to_owned());
        drop(self.tx.send(AssistantMessageEvent::ToolcallDelta { content_index, delta, partial: call.clone() }));
        drop(self.tx.send(AssistantMessageEvent::ToolcallEnd { content_index, tool_call: call }));
    }

    pub fn done(&mut self, reason: StopReason) {
        if self.terminal {
            return;
        }
        self.ensure_started();
        if self.message.content.is_empty() {
            let _ = self.ensure_open(OpenKind::Text);
        }
        self.close_open();
        self.terminal = true;
        self.message.stop_reason = reason;
        drop(self.tx.send(AssistantMessageEvent::Done { reason, message: self.message.clone() }));
    }

    pub fn fail(&mut self, cause: &str, aborted: bool) {
        if self.terminal {
            return;
        }
        self.close_open();
        self.terminal = true;
        let reason = if aborted { StopReason::Aborted } else { StopReason::Error };
        self.message.stop_reason = reason;
        self.message.error_message = Some(error_message(cause));
        drop(self.tx.send(AssistantMessageEvent::Error { reason, error: self.message.clone() }));
    }

    fn ensure_started(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        drop(self.tx.send(AssistantMessageEvent::Start));
    }

    fn ensure_open(&mut self, kind: OpenKind) -> usize {
        if let Some((open_kind, idx)) = self.open
            && open_kind == kind
        {
            return idx;
        }
        self.close_open();
        self.ensure_started();
        let index = self.message.content.len();
        match kind {
            OpenKind::Text => {
                self.message.content.push(Content::Text(TextContent { text: String::new(), text_signature: None }));
                drop(self.tx.send(AssistantMessageEvent::TextStart { content_index: index }));
            }
            OpenKind::Thinking => {
                self.message.content.push(Content::Thinking(ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: None,
                    redacted: None,
                }));
                drop(self.tx.send(AssistantMessageEvent::ThinkingStart { content_index: index }));
            }
        }
        self.open = Some((kind, index));
        index
    }

    fn close_open(&mut self) {
        let Some((kind, index)) = self.open.take() else {
            return;
        };
        match (kind, self.message.content.get(index)) {
            (OpenKind::Text, Some(Content::Text(block))) => {
                self.tx.send(AssistantMessageEvent::TextEnd { content_index: index, content: block.text.clone() }).ok();
            }
            (OpenKind::Thinking, Some(Content::Thinking(block))) => {
                self.tx
                    .send(AssistantMessageEvent::ThinkingEnd { content_index: index, content: block.thinking.clone() })
                    .ok();
            }
            _ => {}
        }
    }
}
