//! `AssistantMessageEvent` and `AssistantMessageEventStream`.
//!
//! Events carry what pi's carry except `partial`: a consumer that needs the in-progress message
//! folds the events (the stream's final `done`/`error` event has the whole message). Tool-call
//! start and delta events carry their block of pi's `partial` (`partial.content[contentIndex]`),
//! since a provider may name or identify a call only after it started streaming (an OpenAI
//! completions `id` that arrives on a later chunk). The stream is a channel fed by a worker
//! thread; [`AbortHandle`] is pi's `AbortSignal`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_shared::redaction::redact_registered_secrets;

use crate::types::{AssistantMessage, Model, StopReason, ToolCall};

/// One `AssistantMessageEvent` (without `partial`, except a tool call's own block).
#[derive(Debug, Clone, PartialEq)]
pub enum AssistantMessageEvent {
    Start,
    TextStart {
        content_index: usize,
    },
    TextDelta {
        content_index: usize,
        delta: String,
    },
    TextEnd {
        content_index: usize,
        content: String,
    },
    ThinkingStart {
        content_index: usize,
    },
    ThinkingDelta {
        content_index: usize,
        delta: String,
    },
    ThinkingEnd {
        content_index: usize,
        content: String,
    },
    /// `partial` is `partial.content[contentIndex]`: the call's id and name as known so far.
    ToolcallStart {
        content_index: usize,
        partial: ToolCall,
    },
    /// `partial` is `partial.content[contentIndex]` after this delta.
    ToolcallDelta {
        content_index: usize,
        delta: String,
        partial: ToolCall,
    },
    ToolcallEnd {
        content_index: usize,
        tool_call: ToolCall,
    },
    Done {
        reason: StopReason,
        message: AssistantMessage,
    },
    Error {
        reason: StopReason,
        error: AssistantMessage,
    },
}

/// The most blocks one reply may have. An event can name any block, and the message must not grow
/// to whatever number a server sends.
pub const MAX_CONTENT_BLOCKS: usize = 4_096;

/// `partial.content[index]` of a message that is folded from events, filled up with `empty` as far
/// as it is missing. `None` past [`MAX_CONTENT_BLOCKS`]: that event is left out.
pub fn content_slot(
    content: &mut Vec<crate::types::Content>,
    index: usize,
    empty: impl Fn() -> crate::types::Content,
) -> Option<&mut crate::types::Content> {
    if content.len() <= index && index < MAX_CONTENT_BLOCKS {
        content.resize_with(index + 1, empty);
    }
    content.get_mut(index)
}

/// `partial.content[index]` when it is a tool call: the block a tool-call start or delta event
/// carries.
pub(crate) fn tool_call_block(content: &[crate::types::Content], index: usize) -> ToolCall {
    match content.get(index) {
        Some(crate::types::Content::ToolCall(call)) => call.clone(),
        _ => ToolCall {
            id: String::new(),
            name: String::new(),
            arguments: Object::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        },
    }
}

impl AssistantMessageEvent {
    /// `event.type`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::TextStart { .. } => "text_start",
            Self::TextDelta { .. } => "text_delta",
            Self::TextEnd { .. } => "text_end",
            Self::ThinkingStart { .. } => "thinking_start",
            Self::ThinkingDelta { .. } => "thinking_delta",
            Self::ThinkingEnd { .. } => "thinking_end",
            Self::ToolcallStart { .. } => "toolcall_start",
            Self::ToolcallDelta { .. } => "toolcall_delta",
            Self::ToolcallEnd { .. } => "toolcall_end",
            Self::Done { .. } => "done",
            Self::Error { .. } => "error",
        }
    }

    /// Whether this event ends the stream.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Error { .. })
    }

    /// pi's event JSON without `partial`.
    pub fn to_json(&self) -> Value {
        let mut o = Object::new();
        o.insert("type", Value::from(self.kind()));
        match self {
            Self::Start => {}
            Self::TextStart { content_index }
            | Self::ThinkingStart { content_index }
            | Self::ToolcallStart { content_index, .. } => {
                o.insert("contentIndex", Value::from(*content_index));
            }
            Self::TextDelta { content_index, delta }
            | Self::ThinkingDelta { content_index, delta }
            | Self::ToolcallDelta { content_index, delta, .. } => {
                o.insert("contentIndex", Value::from(*content_index));
                o.insert("delta", Value::from(delta.as_str()));
            }
            Self::TextEnd { content_index, content } | Self::ThinkingEnd { content_index, content } => {
                o.insert("contentIndex", Value::from(*content_index));
                o.insert("content", Value::from(content.as_str()));
            }
            Self::ToolcallEnd { content_index, tool_call } => {
                o.insert("contentIndex", Value::from(*content_index));
                o.insert("toolCall", tool_call_json(tool_call));
            }
            Self::Done { reason, message } => {
                o.insert("reason", Value::from(reason.as_str()));
                o.insert("message", message.to_json());
            }
            Self::Error { reason, error } => {
                o.insert("reason", Value::from(reason.as_str()));
                o.insert("error", error.to_json());
            }
        }
        Value::Object(o)
    }
}

fn tool_call_json(call: &ToolCall) -> Value {
    aiden_json::to_value(&crate::types::Content::ToolCall(call.clone())).unwrap_or(Value::Null)
}

/// pi's `AbortSignal`: shared, set once.
#[derive(Debug, Clone, Default)]
pub struct AbortHandle(Arc<AtomicBool>);

impl AbortHandle {
    /// A fresh, unaborted handle.
    pub fn new() -> Self {
        Self::default()
    }

    /// `controller.abort()`.
    pub fn abort(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// A non-owning handle that can abort this stream without keeping it alive in a registry.
    pub fn downgrade(&self) -> WeakAbortHandle {
        WeakAbortHandle(Arc::downgrade(&self.0))
    }
}

/// Non-owning counterpart to [`AbortHandle`] for app-level shutdown registries.
#[derive(Debug, Clone, Default)]
pub struct WeakAbortHandle(Weak<AtomicBool>);

impl WeakAbortHandle {
    /// Upgrades to a strong [`AbortHandle`] if the stream's flag is still alive.
    pub fn upgrade(&self) -> Option<AbortHandle> {
        self.0.upgrade().map(AbortHandle)
    }

    /// Aborts the stream if its handle is still alive; returns whether it was still live.
    pub fn abort(&self) -> bool {
        if let Some(flag) = self.0.upgrade() {
            flag.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    /// Whether the underlying [`AbortHandle`] still has at least one live owner.
    pub fn is_alive(&self) -> bool {
        self.0.strong_count() > 0
    }
}

/// `AssistantMessageEventStream`: events in order, ending with `done` or `error`.
#[derive(Debug)]
pub struct EventStream {
    receiver: Receiver<AssistantMessageEvent>,
    abort: AbortHandle,
    finished: bool,
}

impl EventStream {
    /// A stream over `receiver`, aborted through `abort`.
    pub fn new(receiver: Receiver<AssistantMessageEvent>, abort: AbortHandle) -> Self {
        Self { receiver, abort, finished: false }
    }

    /// Pi's `lazyStream`: the stream exists at once, and `setup` (signing the request in, say)
    /// opens the real one on its own thread. A failed setup ends the stream with an error event,
    /// or an aborted one when `abort` was set meanwhile.
    pub fn lazy(
        model: &Model,
        timestamp: f64,
        abort: AbortHandle,
        setup: impl FnOnce() -> Result<Self, String> + Send + 'static,
    ) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut failed = AssistantMessage::pending(model, timestamp);
        let signal = abort.clone();
        std::thread::spawn(move || match setup() {
            Ok(inner) => {
                for event in inner {
                    if sender.send(event).is_err() {
                        return;
                    }
                }
            }
            Err(error) => {
                let reason = if signal.is_aborted() { StopReason::Aborted } else { StopReason::Error };
                failed.stop_reason = reason;
                failed.error_message = Some(redact_registered_secrets(&error, "[redacted]"));
                sender.send(AssistantMessageEvent::Error { reason, error: failed }).ok();
            }
        });
        Self::new(receiver, abort)
    }

    /// The handle that aborts this stream's request.
    pub fn abort_handle(&self) -> AbortHandle {
        self.abort.clone()
    }

    /// The next event, blocking; `None` after the terminal event.
    pub fn next_event(&mut self) -> Option<AssistantMessageEvent> {
        if self.finished {
            return None;
        }
        let event = self.receiver.recv().ok()?;
        self.finished = event.is_terminal();
        Some(event)
    }

    /// The next event if one arrives within `timeout`.
    pub fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<AssistantMessageEvent>, RecvTimeoutError> {
        if self.finished {
            return Ok(None);
        }
        match self.receiver.recv_timeout(timeout) {
            Ok(event) => {
                self.finished = event.is_terminal();
                Ok(Some(event))
            }
            Err(RecvTimeoutError::Disconnected) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `stream.result()`: drain to the final message (`done.message` or `error.error`).
    pub fn result(mut self) -> Option<AssistantMessage> {
        while let Some(event) = self.next_event() {
            match event {
                AssistantMessageEvent::Done { message, .. } => return Some(message),
                AssistantMessageEvent::Error { error, .. } => return Some(error),
                _ => {}
            }
        }
        None
    }
}

impl Iterator for EventStream {
    type Item = AssistantMessageEvent;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_event()
    }
}
