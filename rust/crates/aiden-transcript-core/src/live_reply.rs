//! `renderer/lib/generation-stream.ts`: owner-filtered notifications for one live reply.
//!
//! The TypeScript module subscribes IPC listeners and calls view callbacks. Here it is a
//! state machine: the host feeds each `chat:*` notification to [`LiveReplyStream::handle`],
//! which folds the projection and returns the [`StreamEvent`]s the view must apply. Whether
//! the stream still wants notifications ("listeners attached") is [`LiveReplyStream::is_attached`].
//!
//! Payload shapes owned by other crates (questionnaires, todos, context pressure, approval
//! previews, `AGENTS.md` notices) go through an injected [`StreamPayloadParser`], so this crate
//! needs no dependency on them. The subagent, helper-transcript, and artifact channels are not
//! part of v0.1: they are captured by the buffer for a later handoff but have no handler.

use aiden_core::Clock;
use aiden_json::{JsString, Value};
use aiden_protocol::GenerationTimeline;
use aiden_shared::js::trim;

use crate::model_call_retry::{ModelCallRetryView, parse_model_call_retry_view};
use crate::subagent_transcript::{
    LiveSubagentTranscripts, SubagentTranscriptUpdateV1, fold_live_subagent_transcript,
    parse_subagent_transcript_notification,
};

/// At most this many hook messages per notification.
pub const MAX_HOOK_MESSAGES: usize = 8;
/// Each hook message at most this many UTF-16 units.
pub const MAX_HOOK_MESSAGE_CHARS: usize = 500;
/// At most this many notifications are held across a handoff.
pub const MAX_BUFFERED_HANDOFF_NOTIFICATIONS: usize = 2048;
/// At most this many undelivered guidance messages go back to the draft.
pub const MAX_RESTORED_GUIDANCE: usize = 32;

/// `GenerationStreamChannel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamChannel {
    /// `chat:delta`
    Delta,
    /// `chat:reasoning-delta`
    ReasoningDelta,
    /// `chat:status`
    Status,
    /// `chat:context-pressure`
    ContextPressure,
    /// `chat:done`
    Done,
    /// `chat:error`
    Error,
    /// `chat:timeline`
    Timeline,
    /// `chat:artifact`
    Artifact,
    /// `chat:subagents`
    Subagents,
    /// `chat:subagent-transcript`
    SubagentTranscript,
    /// `chat:tool`
    Tool,
    /// `chat:approval`
    Approval,
    /// `chat:questionnaire`
    Questionnaire,
    /// `chat:todo`
    Todo,
}

impl StreamChannel {
    /// Every channel the buffer captures, in the TypeScript order.
    pub const ALL: [StreamChannel; 14] = [
        Self::Delta,
        Self::ReasoningDelta,
        Self::Status,
        Self::ContextPressure,
        Self::Done,
        Self::Error,
        Self::Timeline,
        Self::Artifact,
        Self::Subagents,
        Self::SubagentTranscript,
        Self::Tool,
        Self::Approval,
        Self::Questionnaire,
        Self::Todo,
    ];

    /// The IPC channel name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Delta => "chat:delta",
            Self::ReasoningDelta => "chat:reasoning-delta",
            Self::Status => "chat:status",
            Self::ContextPressure => "chat:context-pressure",
            Self::Done => "chat:done",
            Self::Error => "chat:error",
            Self::Timeline => "chat:timeline",
            Self::Artifact => "chat:artifact",
            Self::Subagents => "chat:subagents",
            Self::SubagentTranscript => "chat:subagent-transcript",
            Self::Tool => "chat:tool",
            Self::Approval => "chat:approval",
            Self::Questionnaire => "chat:questionnaire",
            Self::Todo => "chat:todo",
        }
    }

    /// The channel for an IPC name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|channel| channel.as_str() == name)
    }
}

/// `BufferedGenerationNotification`.
#[derive(Debug, Clone, PartialEq)]
pub struct BufferedNotification {
    /// Where it arrived.
    pub channel: StreamChannel,
    /// What it carried.
    pub payload: Value,
}

/// `createGenerationStreamBuffer`: captures notifications in the gap between claiming a
/// handoff and attaching the next stream.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationStreamBuffer {
    buffered: Vec<BufferedNotification>,
    active: bool,
}

impl Default for GenerationStreamBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl GenerationStreamBuffer {
    /// A capturing buffer.
    pub fn new() -> Self {
        Self { buffered: Vec::new(), active: true }
    }

    /// Whether it still captures.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Hold one notification (silently dropped past the cap or after drain/dispose).
    pub fn capture(&mut self, channel: StreamChannel, payload: Value) {
        if self.active && self.buffered.len() < MAX_BUFFERED_HANDOFF_NOTIFICATIONS {
            self.buffered.push(BufferedNotification { channel, payload });
        }
    }

    /// Stop capturing and return everything in arrival order.
    pub fn drain(&mut self) -> Vec<BufferedNotification> {
        self.active = false;
        std::mem::take(&mut self.buffered)
    }

    /// Stop capturing and discard what was held.
    pub fn dispose(&mut self) {
        self.active = false;
        self.buffered.clear();
    }
}

/// `GenerationStreamScope`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamScope {
    /// The chat the reply belongs to.
    pub chat_id: String,
    /// Its workspace, when known.
    pub workspace_id: Option<String>,
}

/// `GenerationStreamProjection`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StreamProjection {
    /// Reply text so far.
    pub content: String,
    /// Epoch ms of the last non-empty text delta.
    pub last_text_delta_at: Option<f64>,
    /// Reasoning text so far.
    pub reasoning: String,
    /// The latest timeline.
    pub timeline: Option<GenerationTimeline>,
    /// Subagent run snapshots folded so far for this generation.
    pub subagents: Vec<Value>,
    /// Live helper conversation updates folded so far, by run id.
    pub subagent_transcripts: LiveSubagentTranscripts,
    /// Native (`render_ui`) visuals presented so far for this generation.
    pub ui_visuals: Vec<Value>,
}

/// Parsers for payloads whose contracts live in other crates. Each returns the normalized
/// payload or `None` to drop it (fail closed).
pub trait StreamPayloadParser {
    /// `parseAgentsInstructionNotices`.
    fn agents_instruction_notices(&self, value: Option<&Value>) -> Option<Value>;
    /// `parseChatContextPressureNotification`: `(streamId, pressure)`.
    fn context_pressure(&self, value: &Value) -> Option<(String, Value)>;
    /// The approval prompt the view shows (`approvalId` … `canAllow`), already filtered.
    fn approval(&self, value: &Value) -> Option<Value>;
    /// `parseAskUserQuestionPrompt`.
    fn questionnaire(&self, value: &Value) -> Option<Value>;
    /// `parseTodoSnapshotView`: `(chatId, snapshot)`.
    fn todo(&self, value: Option<&Value>) -> Option<(String, Value)>;
    /// `parseChatArtifactEventV1`; the default takes the event as it came.
    fn artifact(&self, value: &Value) -> Option<Value> {
        Some(value.clone())
    }
}

/// What the view must apply (the TypeScript `StreamCallbacks`).
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// `onDelta`
    Delta(String),
    /// `onReset`: an overflow retry discarded the text so far.
    Reset,
    /// `onReasoningDelta`
    ReasoningDelta(String),
    /// `onStatus`
    Status(String),
    /// `onAgentsInstructionNotices`
    AgentsInstructionNotices(Value),
    /// `onHookMessages`
    HookMessages(Vec<String>),
    /// `onRetrying`
    Retrying(ModelCallRetryView),
    /// `onContextPressure`
    ContextPressure(Value),
    /// `restoreUndeliveredGuidance(chatId, guidance)`: merge guidance back into the draft.
    RestoreUndeliveredGuidance {
        /// Whose draft.
        chat_id: String,
        /// The messages, in order.
        guidance: Vec<String>,
    },
    /// `onDone`: the host settles it and then calls [`LiveReplyStream::finish_done`].
    Done {
        /// Final text.
        content: String,
        /// Final reasoning.
        reasoning: Option<String>,
        /// Final timeline.
        timeline: Option<GenerationTimeline>,
        /// The saved chat, as sent.
        chat: Option<Value>,
    },
    /// `onError`
    Error {
        /// What failed.
        message: String,
        /// Partial text.
        content: Option<String>,
        /// Partial reasoning.
        reasoning: Option<String>,
        /// Partial timeline.
        timeline: Option<GenerationTimeline>,
        /// The saved chat, as sent.
        chat: Option<Value>,
    },
    /// `onTimeline`
    Timeline(GenerationTimeline),
    /// `onTool`
    Tool {
        /// `ToolPhase`.
        phase: String,
        /// Which tool.
        tool_name: String,
    },
    /// `onApproval`
    Approval(Value),
    /// `onQuestionnaire`
    Questionnaire(Value),
    /// `onTodo`
    Todo(Value),
    /// `onSubagents`
    Subagents(Value),
    /// `onSubagentTranscript`
    SubagentTranscript(SubagentTranscriptUpdateV1),
    /// `onArtifactEvent`
    Artifact(Value),
}

/// Optional callbacks the view registered; a channel with no handler is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamHandlers {
    /// `callbacks.onTodo` is set.
    pub todo: bool,
    /// `callbacks.onSubagents` is set.
    pub subagents: bool,
    /// `callbacks.onSubagentTranscript` is set.
    pub subagent_transcript: bool,
    /// `callbacks.onArtifactEvent` is set.
    pub artifact: bool,
}

/// Where the stream is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Open,
    /// `chat:done` arrived; listeners stay attached until the host's `onDone` settles.
    Settling,
    Disposed,
}

/// `subscribeGenerationStream`.
#[derive(Debug, Clone)]
pub struct LiveReplyStream {
    stream_id: String,
    scope: StreamScope,
    handlers: StreamHandlers,
    projection: StreamProjection,
    phase: Phase,
    terminal_seen: bool,
}

fn string_field<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn timeline_field(payload: &Value) -> Option<GenerationTimeline> {
    payload.get("timeline").and_then(|value| aiden_json::from_value_ref(value).ok())
}

/// `parseHookMessages`.
pub fn parse_hook_messages(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_js_string)
        .filter(|message| !trim(message.as_str()).is_empty())
        .take(MAX_HOOK_MESSAGES)
        .map(|message| {
            if message.utf16_len() > MAX_HOOK_MESSAGE_CHARS {
                let units = message.to_utf16();
                let mut head =
                    JsString::from_utf16(units.get(..MAX_HOOK_MESSAGE_CHARS - 1).unwrap_or(&units)).into_string();
                head.push('…');
                head
            } else {
                message.as_str().to_owned()
            }
        })
        .collect()
}

/// `undeliveredGuidanceFromTerminal`.
pub fn undelivered_guidance_from_terminal(payload: &Value) -> Vec<String> {
    let Some(items) = payload.get("undeliveredGuidance").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| !trim(text).is_empty())
        .take(MAX_RESTORED_GUIDANCE)
        .map(str::to_owned)
        .collect()
}

impl LiveReplyStream {
    /// Attach to `stream_id`, seeded from a handed-over projection, then replay anything
    /// buffered during the handoff. Returns the stream and the events the replay produced.
    pub fn subscribe(
        stream_id: impl Into<String>,
        scope: StreamScope,
        handlers: StreamHandlers,
        initial: Option<StreamProjection>,
        buffered: &[BufferedNotification],
        parser: &dyn StreamPayloadParser,
        clock: &dyn Clock,
    ) -> (Self, Vec<StreamEvent>) {
        let mut stream = Self {
            stream_id: stream_id.into(),
            scope,
            handlers,
            projection: initial.unwrap_or_default(),
            phase: Phase::Open,
            terminal_seen: false,
        };
        let events = stream.replay(buffered, parser, clock);
        (stream, events)
    }

    /// The stream this view follows.
    pub fn stream_id(&self) -> &str {
        &self.stream_id
    }

    /// The listeners are still attached (open, or a done handler is still settling).
    pub fn is_attached(&self) -> bool {
        self.phase != Phase::Disposed
    }

    /// True once a terminal `chat:done` or `chat:error` was processed.
    pub fn settled(&self) -> bool {
        self.terminal_seen
    }

    /// Detach every listener.
    pub fn dispose(&mut self) {
        self.phase = Phase::Disposed;
    }

    /// The projection a detached view hands over.
    pub fn projection(&self) -> &StreamProjection {
        &self.projection
    }

    /// Replay buffered notifications in order; stops at dispose or the first terminal.
    pub fn replay(
        &mut self,
        items: &[BufferedNotification],
        parser: &dyn StreamPayloadParser,
        clock: &dyn Clock,
    ) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        for item in items {
            if self.phase == Phase::Disposed || self.terminal_seen {
                break;
            }
            events.extend(self.handle(item.channel, &item.payload, parser, clock));
        }
        events
    }

    /// The host's `onDone` settled; an `Err` reports through `onError`. Detaches either way.
    pub fn finish_done(&mut self, result: Result<(), String>) -> Vec<StreamEvent> {
        if self.phase != Phase::Settling {
            return Vec::new();
        }
        self.phase = Phase::Disposed;
        match result {
            Ok(()) => Vec::new(),
            Err(message) => {
                vec![StreamEvent::Error { message, content: None, reasoning: None, timeline: None, chat: None }]
            }
        }
    }

    fn own(&self, payload: &Value) -> bool {
        string_field(payload, "streamId") == Some(self.stream_id.as_str())
    }

    fn restore_guidance(&self, payload: &Value) -> Option<StreamEvent> {
        let guidance = undelivered_guidance_from_terminal(payload);
        (!guidance.is_empty())
            .then(|| StreamEvent::RestoreUndeliveredGuidance { chat_id: self.scope.chat_id.clone(), guidance })
    }

    /// Feed one notification that arrived on `channel`.
    pub fn handle(
        &mut self,
        channel: StreamChannel,
        payload: &Value,
        parser: &dyn StreamPayloadParser,
        clock: &dyn Clock,
    ) -> Vec<StreamEvent> {
        if self.phase == Phase::Disposed {
            return Vec::new();
        }
        let mut events = Vec::new();
        match channel {
            StreamChannel::Delta => {
                if !self.own(payload) {
                    return events;
                }
                if payload.get("reset").and_then(Value::as_bool) == Some(true) {
                    self.projection.content.clear();
                    self.projection.last_text_delta_at = None;
                    self.projection.reasoning.clear();
                    events.push(StreamEvent::Reset);
                } else {
                    let delta = string_field(payload, "delta").unwrap_or_default().to_owned();
                    self.projection.content.push_str(&delta);
                    if !delta.is_empty() {
                        self.projection.last_text_delta_at = Some(clock.now_ms() as f64);
                    }
                    events.push(StreamEvent::Delta(delta));
                }
            }
            StreamChannel::ReasoningDelta => {
                if self.own(payload) {
                    let delta = string_field(payload, "delta").unwrap_or_default().to_owned();
                    self.projection.reasoning.push_str(&delta);
                    events.push(StreamEvent::ReasoningDelta(delta));
                }
            }
            StreamChannel::Status => {
                if !self.own(payload) {
                    return events;
                }
                match string_field(payload, "phase") {
                    Some("agents_instructions_limited") => {
                        if let Some(notices) = parser.agents_instruction_notices(payload.get("notices")) {
                            events.push(StreamEvent::AgentsInstructionNotices(notices));
                        }
                    }
                    Some("hook_messages") => {
                        let messages = parse_hook_messages(payload.get("messages"));
                        if !messages.is_empty() {
                            events.push(StreamEvent::HookMessages(messages));
                        }
                    }
                    Some("retrying") => {
                        if let Some(retry) = parse_model_call_retry_view(payload.get("retry")) {
                            events.push(StreamEvent::Retrying(retry));
                        }
                    }
                    phase => events.push(StreamEvent::Status(phase.unwrap_or_default().to_owned())),
                }
            }
            StreamChannel::ContextPressure => {
                if let Some((stream_id, pressure)) = parser.context_pressure(payload)
                    && stream_id == self.stream_id
                {
                    events.push(StreamEvent::ContextPressure(pressure));
                }
            }
            StreamChannel::Done => {
                if !self.own(payload) || self.terminal_seen {
                    return events;
                }
                self.terminal_seen = true;
                self.phase = Phase::Settling;
                events.extend(self.restore_guidance(payload));
                events.push(StreamEvent::Done {
                    content: string_field(payload, "content").unwrap_or_default().to_owned(),
                    reasoning: string_field(payload, "reasoning").map(str::to_owned),
                    timeline: timeline_field(payload),
                    chat: payload.get("chat").cloned(),
                });
            }
            StreamChannel::Error => {
                if !self.own(payload) || self.terminal_seen {
                    return events;
                }
                self.terminal_seen = true;
                events.extend(self.restore_guidance(payload));
                events.push(StreamEvent::Error {
                    message: string_field(payload, "message").unwrap_or_default().to_owned(),
                    content: string_field(payload, "content").map(str::to_owned),
                    reasoning: string_field(payload, "reasoning").map(str::to_owned),
                    timeline: timeline_field(payload),
                    chat: payload.get("chat").cloned(),
                });
                // Released before the view applies the error, so a failing handler cannot leak them.
                self.phase = Phase::Disposed;
            }
            StreamChannel::Timeline => {
                if self.own(payload)
                    && let Some(timeline) = timeline_field(payload)
                {
                    self.projection.timeline = Some(timeline.clone());
                    events.push(StreamEvent::Timeline(timeline));
                }
            }
            StreamChannel::Tool => {
                if self.own(payload) {
                    events.push(StreamEvent::Tool {
                        phase: string_field(payload, "phase").unwrap_or_default().to_owned(),
                        tool_name: string_field(payload, "toolName").unwrap_or_default().to_owned(),
                    });
                }
            }
            StreamChannel::Approval => {
                if self.own(payload)
                    && let Some(approval) = parser.approval(payload)
                {
                    events.push(StreamEvent::Approval(approval));
                }
            }
            StreamChannel::Questionnaire => {
                if self.own(payload)
                    && let Some(prompt) = parser.questionnaire(payload)
                {
                    events.push(StreamEvent::Questionnaire(prompt));
                }
            }
            StreamChannel::Todo => {
                if self.handlers.todo
                    && self.own(payload)
                    && let Some((chat_id, snapshot)) = parser.todo(payload.get("snapshot"))
                    && chat_id == self.scope.chat_id
                {
                    events.push(StreamEvent::Todo(snapshot));
                }
            }
            StreamChannel::Subagents => {
                if self.handlers.subagents
                    && self.own(payload)
                    && let Some(snapshot) = payload.get("snapshot")
                    && snapshot.get("generationId").and_then(Value::as_str) == Some(self.stream_id.as_str())
                    && let Some(run_id) = snapshot.get("runId").and_then(Value::as_str)
                    && snapshot.get("chatId").and_then(Value::as_str) == Some(self.scope.chat_id.as_str())
                    && self
                        .scope
                        .workspace_id
                        .as_deref()
                        .is_none_or(|ws| snapshot.get("workspaceId").and_then(Value::as_str) == Some(ws))
                {
                    let rev = snapshot.get("revision").and_then(Value::as_f64).unwrap_or(0.0);
                    if let Some(existing) = self
                        .projection
                        .subagents
                        .iter_mut()
                        .find(|s| s.get("runId").and_then(Value::as_str) == Some(run_id))
                    {
                        let cur_rev = existing.get("revision").and_then(Value::as_f64).unwrap_or(0.0);
                        if rev > cur_rev {
                            *existing = snapshot.clone();
                        }
                    } else {
                        self.projection.subagents.push(snapshot.clone());
                    }
                    events.push(StreamEvent::Subagents(snapshot.clone()));
                }
            }
            StreamChannel::SubagentTranscript => {
                if (self.handlers.subagents || self.handlers.subagent_transcript)
                    && let Some(notification) = parse_subagent_transcript_notification(payload)
                    && notification.stream_id == self.stream_id
                {
                    fold_live_subagent_transcript(
                        &mut self.projection.subagent_transcripts,
                        notification.update.clone(),
                    );
                    if self.handlers.subagent_transcript {
                        events.push(StreamEvent::SubagentTranscript(notification.update));
                    }
                }
            }
            StreamChannel::Artifact => {
                if self.handlers.artifact
                    && self.own(payload)
                    && let Some(event) = payload.get("event").and_then(|event| parser.artifact(event))
                    && let Some(op) = string_field(&event, "operation")
                {
                    match op {
                        "ui" => {
                            if let Some(visual) = event.get("visual")
                                && let Some(id) = string_field(visual, "id")
                            {
                                if let Some(existing) =
                                    self.projection.ui_visuals.iter_mut().find(|v| string_field(v, "id") == Some(id))
                                {
                                    *existing = visual.clone();
                                } else {
                                    self.projection.ui_visuals.push(visual.clone());
                                }
                                events.push(StreamEvent::Artifact(event.clone()));
                            }
                        }
                        "reset" => {
                            self.projection.ui_visuals.clear();
                            events.push(StreamEvent::Artifact(event.clone()));
                        }
                        "present" | "draft" | "draft_end" | "ui_draft" => {
                            events.push(StreamEvent::Artifact(event.clone()));
                        }
                        _ => {}
                    }
                }
            }
        }
        events
    }
}
