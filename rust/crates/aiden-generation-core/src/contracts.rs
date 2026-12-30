//! The agent contracts shared by the agent runtime, Aiden Remote and the apps: who owns a
//! generation ([`GenerationOwner`]), what it streams ([`GenerationEvent`], one variant per
//! generation IPC channel so the desktop live stream and Remote's SSE journal both project from
//! it), what drives it ([`AgentCommand`]), and the ports it reports through ([`UsagePort`],
//! [`SpendingPort`], [`LimitsPort`], [`MemoryFactsPort`]).
//!
//! Plain Rust types only: no provider, Pi or async-runtime types. Payloads the TS keeps as
//! untyped records (a chat, a questionnaire, approval details) stay [`Value`]s.

use aiden_json::{JsString, Object, Value};
use aiden_protocol::{Attachment, GenerationCancellationOrigin};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use crate::channels::{
    CHAT_APPROVAL, CHAT_DELTA, CHAT_DONE, CHAT_ERROR, CHAT_GUIDANCE_RETURNED, CHAT_QUESTIONNAIRE, CHAT_REASONING_DELTA,
    CHAT_STATUS, CHAT_TIMELINE, CHAT_TOOL,
};

/// Who owns a generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GenerationOwnerKind {
    /// A desktop window's document.
    Renderer,
    /// A paired Aiden Remote device.
    Remote,
    /// A headless run (routine, Bot, `aiden serve`).
    Headless,
}

/// `GenerationOwner { kind, id }`: the document, device or headless run a stream belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GenerationOwner {
    /// Kind.
    pub kind: GenerationOwnerKind,
    /// Document id, device id, or headless run id.
    pub id: String,
}

/// `chat:tool` phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolPhase {
    /// The call started.
    Call,
    /// It returned.
    Result,
    /// It failed.
    Error,
    /// A gate or a denial blocked it.
    Blocked,
}

impl ToolPhase {
    /// Wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Result => "result",
            Self::Error => "error",
            Self::Blocked => "blocked",
        }
    }
}

/// `chat:status` phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusPhase {
    /// A local model is loading.
    ModelLoading,
    /// It finished loading.
    ModelReady,
    /// AGENTS.md instructions were cut to fit.
    AgentsInstructionsLimited,
    /// The provider call is being retried.
    Retrying,
    /// Hooks returned messages to show.
    HookMessages,
}

impl StatusPhase {
    /// Wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ModelLoading => "model_loading",
            Self::ModelReady => "model_ready",
            Self::AgentsInstructionsLimited => "agents_instructions_limited",
            Self::Retrying => "retrying",
            Self::HookMessages => "hook_messages",
        }
    }
}

/// How an approval prompt left the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApprovalOutcome {
    /// The person allowed it.
    Allowed,
    /// The person denied it.
    Denied,
    /// The run ended first.
    Cancelled,
    /// The owning window went away.
    Detached,
    /// It could not be presented.
    Unavailable,
}

impl ApprovalOutcome {
    /// Wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Cancelled => "cancelled",
            Self::Detached => "detached",
            Self::Unavailable => "unavailable",
        }
    }
}

/// `ToolApprovalPrompt` without its stream id (the event carries it).
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalPrompt {
    /// Approval id.
    pub approval_id: String,
    /// Renderer-safe tool call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// One-line summary.
    pub summary: JsString,
    /// `ToolApprovalDetails`.
    pub details: Option<Value>,
    /// The exact command or change; owning desktop window only.
    pub preview: Option<Value>,
    /// The command in plain words.
    pub reading: Option<Value>,
    /// Offered scopes; `None` means once only.
    pub scopes: Option<Vec<ToolApprovalScope>>,
    /// Desktop only: Auto would hand this call to the judge.
    pub auto_would_judge: bool,
}

/// An `ask_user_question` prompt (`chat:questionnaire`).
#[derive(Debug, Clone, PartialEq)]
pub struct QuestionPrompt {
    /// Prompt id.
    pub prompt_id: String,
    /// Renderer-safe tool call id.
    pub tool_call_id: String,
    /// The bounded question grammar, as validated by the questionnaire coordinator.
    pub questions: Value,
    /// ISO time the agent stops waiting.
    pub expires_at: Option<String>,
}

/// The fields `chat:done` and `chat:error` share.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GenerationEnd {
    /// Visible text kept.
    pub content: Option<JsString>,
    /// Deliberately exposed reasoning kept.
    pub reasoning: Option<JsString>,
    /// Final bounded timeline snapshot (JS key order).
    pub timeline: Option<Value>,
    /// The saved chat.
    pub chat: Option<Value>,
    /// Whether the run was cancelled.
    pub cancelled: bool,
    /// First-writer-wins cancellation provenance.
    pub cancellation_origin: Option<GenerationCancellationOrigin>,
    /// The run was stopped before it showed anything and its window asked for the prompt back:
    /// no empty reply is saved, and the window takes the prompt out of the chat.
    pub empty_output: bool,
    /// Accepted Steer text Pi never read; the renderer restores it to the draft.
    pub undelivered_guidance: Option<Vec<JsString>>,
    /// The closed `providerFailure` metadata (`ProviderFailureV1` JSON) of a provider failure,
    /// which the writer saves on the failed reply. Not part of the wire event.
    pub provider_failure: Option<Value>,
    /// The run's final timeline snapshot even when [`Self::timeline`] is not kept (a completed
    /// run with no steps), for the reply's `turnStats`. Not part of the wire event.
    pub timeline_snapshot: Option<Value>,
    /// Each tool call's raw provider id → its renderer-safe `call-N` id, so the writer can place a
    /// reply's images at the call that produced them (`timeline.publicToolCallId`). Not part of the
    /// wire event.
    pub public_tool_call_ids: Option<Value>,
    /// The `TurnCheckpointSummaryV1` of a turn whose files were recorded before and after it, which
    /// the writer saves on the reply (`turnCheckpoint`). Not part of the wire event.
    pub turn_checkpoint: Option<Value>,
}

/// What a generation streams.
#[derive(Debug, Clone, PartialEq)]
pub enum GenerationEventBody {
    /// `chat:delta`; `reset` replaces the visible text.
    Delta {
        /// Appended text (empty with `reset`).
        delta: JsString,
        /// Whether the renderer clears its text first.
        reset: bool,
    },
    /// `chat:reasoning-delta`.
    ReasoningDelta {
        /// Appended readable reasoning.
        delta: JsString,
    },
    /// `chat:tool`.
    Tool {
        /// Phase.
        phase: ToolPhase,
        /// Tool name.
        tool_name: String,
    },
    /// `chat:status`.
    Status {
        /// Phase.
        phase: StatusPhase,
        /// Extra phase fields (`notices`, `messages`, retry details) in wire order.
        fields: Object,
    },
    /// `chat:approval`.
    Approval(ApprovalPrompt),
    /// A shown approval prompt settled or was withdrawn (host-internal, no IPC channel).
    ApprovalWithdrawn {
        /// Approval id.
        approval_id: String,
        /// Outcome.
        outcome: ApprovalOutcome,
    },
    /// `chat:questionnaire`.
    Question(QuestionPrompt),
    /// A shown questionnaire settled or was withdrawn (host-internal, no IPC channel).
    QuestionWithdrawn {
        /// Prompt id.
        prompt_id: String,
    },
    /// `chat:timeline`: a bounded timeline v3 snapshot.
    Timeline {
        /// The snapshot (JS key order; see [`crate::timeline::to_typed`]).
        timeline: Value,
    },
    /// `chat:guidance-returned`: guidance whose visible save Stop stopped waiting for, and which
    /// then did not land. It arrives after the stream's terminal.
    GuidanceReturned {
        /// Whose draft it goes back to.
        chat_id: String,
        /// The messages, in order.
        guidance: Vec<JsString>,
    },
    /// `chat:done`.
    Done(GenerationEnd),
    /// `chat:error`.
    Error {
        /// The visible message.
        message: String,
        /// What the run kept.
        end: GenerationEnd,
    },
}

/// One event of one generation.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationEvent {
    /// Who owns the stream.
    pub owner: GenerationOwner,
    /// Stream id.
    pub stream_id: String,
    /// What happened.
    pub body: GenerationEventBody,
}

fn insert_end(out: &mut Object, end: &GenerationEnd) {
    if let Some(reasoning) = &end.reasoning {
        out.insert("reasoning", Value::String(reasoning.clone()));
    }
    if let Some(timeline) = &end.timeline {
        out.insert("timeline", timeline.clone());
    }
    if let Some(chat) = &end.chat {
        out.insert("chat", chat.clone());
    }
    if end.cancelled {
        out.insert("cancelled", Value::Bool(true));
    }
    if let Some(origin) = end.cancellation_origin
        && let Ok(origin) = aiden_json::to_value(&origin)
    {
        out.insert("cancellationOrigin", origin);
    }
    if end.empty_output {
        out.insert("emptyOutput", Value::Bool(true));
    }
    if let Some(guidance) = &end.undelivered_guidance {
        out.insert("undeliveredGuidance", Value::Array(guidance.iter().cloned().map(Value::String).collect()));
    }
}

impl GenerationEvent {
    /// The notification channel the desktop sends this on; `None` for host-internal events.
    pub fn channel(&self) -> Option<&'static str> {
        Some(match &self.body {
            GenerationEventBody::Delta { .. } => CHAT_DELTA,
            GenerationEventBody::ReasoningDelta { .. } => CHAT_REASONING_DELTA,
            GenerationEventBody::Tool { .. } => CHAT_TOOL,
            GenerationEventBody::Status { .. } => CHAT_STATUS,
            GenerationEventBody::Approval(_) => CHAT_APPROVAL,
            GenerationEventBody::Question(_) => CHAT_QUESTIONNAIRE,
            GenerationEventBody::Timeline { .. } => CHAT_TIMELINE,
            GenerationEventBody::GuidanceReturned { .. } => CHAT_GUIDANCE_RETURNED,
            GenerationEventBody::Done(_) => CHAT_DONE,
            GenerationEventBody::Error { .. } => CHAT_ERROR,
            GenerationEventBody::ApprovalWithdrawn { .. } | GenerationEventBody::QuestionWithdrawn { .. } => {
                return None;
            }
        })
    }

    /// The IPC payload `sendGeneration(streamId, channel, payload)` carries, in TS key order;
    /// `None` for host-internal events.
    pub fn notification_payload(&self) -> Option<Value> {
        let mut out = Object::new();
        out.insert("streamId", Value::from(self.stream_id.as_str()));
        match &self.body {
            GenerationEventBody::Delta { delta, reset } => {
                out.insert("delta", Value::String(delta.clone()));
                if *reset {
                    out.insert("reset", Value::Bool(true));
                }
            }
            GenerationEventBody::ReasoningDelta { delta } => {
                out.insert("delta", Value::String(delta.clone()));
            }
            GenerationEventBody::Tool { phase, tool_name } => {
                out.insert("phase", Value::from(phase.as_str()));
                out.insert("toolName", Value::from(tool_name.as_str()));
            }
            GenerationEventBody::Status { phase, fields } => {
                out.insert("phase", Value::from(phase.as_str()));
                for (key, value) in fields.iter() {
                    out.insert(key.as_str(), value.clone());
                }
            }
            GenerationEventBody::Approval(prompt) => {
                out.insert("approvalId", Value::from(prompt.approval_id.as_str()));
                out.insert("toolCallId", Value::from(prompt.tool_call_id.as_str()));
                out.insert("toolName", Value::from(prompt.tool_name.as_str()));
                out.insert("summary", Value::String(prompt.summary.clone()));
                for (key, value) in
                    [("details", &prompt.details), ("preview", &prompt.preview), ("reading", &prompt.reading)]
                {
                    if let Some(value) = value {
                        out.insert(key, value.clone());
                    }
                }
                if let Some(scopes) = &prompt.scopes {
                    out.insert(
                        "scopes",
                        Value::Array(scopes.iter().map(|scope| Value::from(scope.as_str())).collect()),
                    );
                }
                if prompt.auto_would_judge {
                    out.insert("autoWouldJudge", Value::Bool(true));
                }
            }
            GenerationEventBody::Question(prompt) => {
                out.insert("promptId", Value::from(prompt.prompt_id.as_str()));
                out.insert("toolCallId", Value::from(prompt.tool_call_id.as_str()));
                out.insert("questions", prompt.questions.clone());
                if let Some(expires_at) = &prompt.expires_at {
                    out.insert("expiresAt", Value::from(expires_at.as_str()));
                }
            }
            GenerationEventBody::Timeline { timeline } => {
                out.insert("timeline", timeline.clone());
            }
            GenerationEventBody::GuidanceReturned { chat_id, guidance } => {
                out.insert("chatId", Value::from(chat_id.as_str()));
                out.insert("undeliveredGuidance", Value::Array(guidance.iter().cloned().map(Value::String).collect()));
            }
            GenerationEventBody::Done(end) => {
                out.insert("content", Value::String(end.content.clone().unwrap_or_default()));
                insert_end(&mut out, end);
            }
            GenerationEventBody::Error { message, end } => {
                out.insert("message", Value::from(message.as_str()));
                if let Some(content) = &end.content {
                    out.insert("content", Value::String(content.clone()));
                }
                insert_end(&mut out, end);
            }
            GenerationEventBody::ApprovalWithdrawn { .. } | GenerationEventBody::QuestionWithdrawn { .. } => {
                return None;
            }
        }
        Some(Value::Object(out))
    }

    /// Whether this event ends the stream.
    pub fn is_terminal(&self) -> bool {
        matches!(self.body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. })
    }
}

/// The id of the newest assistant message of a saved chat (`lastAssistantMessage`), which the
/// Remote `done` event names.
pub fn last_assistant_message_id(chat: &Value) -> Option<&str> {
    chat.get("messages")?
        .as_array()?
        .iter()
        .rev()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))?
        .get("id")?
        .as_str()
}

/// A one-shot reply channel (no async runtime in the contract).
pub type Reply<T> = Box<dyn FnOnce(T) + Send>;

/// Why a Stop was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CancelOrigin {
    /// The person pressed Stop.
    UserStop,
    /// The person pressed Stop in the composer that sent the prompt, and wants it back when
    /// nothing visible was answered yet (`{ takeBackOnEmpty: true }`). Honored only for the
    /// window that owns the run.
    UserStopTakeBack,
    /// A lifecycle event (chat deleted, workspace authority changed, app quitting, ...).
    Lifecycle(GenerationCancellationOrigin),
}

impl CancelOrigin {
    /// Whether a person pressed Stop, so the run's owner must be the one asking.
    pub fn is_user_stop(self) -> bool {
        matches!(self, Self::UserStop | Self::UserStopTakeBack)
    }

    /// The origin the run's timeline records.
    pub fn recorded(self) -> GenerationCancellationOrigin {
        match self {
            Self::UserStop | Self::UserStopTakeBack => GenerationCancellationOrigin::UserStop,
            Self::Lifecycle(origin) => origin,
        }
    }
}

/// How queued input joins a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunInputMode {
    /// Steer the running turn.
    Steer,
    /// Queue a follow-up turn.
    FollowUp,
}

/// An approval decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApprovalDecision {
    /// Allow, remembering the grant at `scope`.
    Allow {
        /// Scope; only an offered scope is honored.
        scope: ToolApprovalScope,
    },
    /// Deny.
    Deny,
    /// `detachRenderer`: the window left the chat, so the card is unavailable rather than denied.
    /// The model is told the approval is unavailable while the response continues in the
    /// background, never that the person refused it.
    Detached,
}

/// What a turn starts with.
#[derive(Debug, Clone, PartialEq)]
pub struct StartTurnParams {
    /// Chat id.
    pub chat_id: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Requested thinking level.
    pub thinking_level: Option<String>,
    /// The new user message.
    pub content: JsString,
    /// Its attachments.
    pub attachments: Vec<Attachment>,
    /// Remote turn id, when a device started it.
    pub turn_id: Option<String>,
    /// The visible chat message this turn's input was already saved as (the journal's
    /// `aiden.chat-message.v1` marker).
    pub visible_message_id: Option<String>,
    /// Start fields this build does not model yet, kept verbatim.
    pub extra: Object,
}

/// A started turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartReceipt {
    /// The stream the turn's events arrive on.
    pub stream_id: String,
    /// A Stop ended the turn while it was being prepared (`llmClient.start` answers `false`).
    pub stopped: bool,
}

/// Why a command was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentCommandError {
    /// The chat already has a live turn.
    Busy,
    /// A usage or spending limit refused admission, with the notice to show.
    Limited(LimitNotice),
    /// The owner does not own the stream.
    NotOwner,
    /// Anything else, with a visible message.
    Failed(String),
}

/// What drives the agent.
pub enum AgentCommand {
    /// Start a turn.
    StartTurn {
        /// Stream id the caller allocated.
        stream_id: String,
        /// Owner.
        owner: GenerationOwner,
        /// Parameters.
        params: Box<StartTurnParams>,
        /// Admission result.
        reply: Reply<Result<StartReceipt, AgentCommandError>>,
    },
    /// Steer or queue input into a live run.
    RunInput {
        /// Stream.
        stream_id: String,
        /// Owner.
        owner: GenerationOwner,
        /// Steer or follow-up.
        mode: RunInputMode,
        /// The text.
        text: JsString,
        /// Whether it was accepted.
        reply: Reply<Result<(), AgentCommandError>>,
    },
    /// Stop a run.
    Cancel {
        /// Stream.
        stream_id: String,
        /// Owner.
        owner: GenerationOwner,
        /// Why.
        origin: CancelOrigin,
    },
    /// Answer an approval prompt.
    Approve {
        /// Approval id.
        approval_id: String,
        /// Owner (owner-checked).
        owner: GenerationOwner,
        /// Decision.
        decision: ApprovalDecision,
        /// Whether the decision settled a live prompt.
        reply: Reply<bool>,
    },
    /// Set a chat's own thinking level.
    SetThinkingLevel {
        /// Chat id.
        chat_id: String,
        /// Owner.
        owner: GenerationOwner,
        /// The level, or `None` to follow the model's saved level.
        level: Option<String>,
        /// Whether it was saved.
        reply: Reply<Result<(), AgentCommandError>>,
    },
}

impl std::fmt::Debug for AgentCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StartTurn { stream_id, owner, params, .. } => f
                .debug_struct("StartTurn")
                .field("stream_id", stream_id)
                .field("owner", owner)
                .field("chat_id", &params.chat_id)
                .finish_non_exhaustive(),
            Self::RunInput { stream_id, owner, mode, .. } => f
                .debug_struct("RunInput")
                .field("stream_id", stream_id)
                .field("owner", owner)
                .field("mode", mode)
                .finish_non_exhaustive(),
            Self::Cancel { stream_id, owner, origin } => f
                .debug_struct("Cancel")
                .field("stream_id", stream_id)
                .field("owner", owner)
                .field("origin", origin)
                .finish(),
            Self::Approve { approval_id, owner, decision, .. } => f
                .debug_struct("Approve")
                .field("approval_id", approval_id)
                .field("owner", owner)
                .field("decision", decision)
                .finish_non_exhaustive(),
            Self::SetThinkingLevel { chat_id, owner, level, .. } => f
                .debug_struct("SetThinkingLevel")
                .field("chat_id", chat_id)
                .field("owner", owner)
                .field("level", level)
                .finish_non_exhaustive(),
        }
    }
}

/// A port failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PortError(pub String);

/// Whose spending or usage a record counts toward.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UsageOwner {
    /// A chat.
    Chat(String),
    /// A Bot.
    Bot(String),
}

/// One finished turn's token usage (`usage.json`, recorded per turn; D18).
#[derive(Debug, Clone, PartialEq)]
pub struct TurnUsageRecord {
    /// Whose turn.
    pub owner: UsageOwner,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Input tokens.
    pub input_tokens: f64,
    /// Output tokens.
    pub output_tokens: f64,
    /// Cache-read tokens.
    pub cache_read_tokens: f64,
    /// Cache-write tokens.
    pub cache_write_tokens: f64,
    /// Epoch milliseconds the turn finished.
    pub finished_at: f64,
}

/// Records per-turn usage.
pub trait UsagePort: Send + Sync {
    /// Records one turn.
    fn record_turn(&self, record: &TurnUsageRecord) -> Result<(), PortError>;
}

/// One provider response's cost (`spending.json`, recorded per response; D18).
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseSpend {
    /// Whose response.
    pub owner: UsageOwner,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Cost in US dollars.
    pub cost_usd: f64,
    /// Unique per response.
    pub dispatch_id: String,
    /// Epoch milliseconds.
    pub at: f64,
}

/// `SpendingState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpendingState {
    /// Under the limit.
    Under,
    /// Close to it.
    Nearing,
    /// At or over it.
    Reached,
}

/// `SpendingStatusView`: one chat's or Bot's spending against its limit.
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingStatusView {
    /// Owner.
    pub owner: UsageOwner,
    /// `"chat"` (whole chat) or `"month"` (a Bot's month).
    pub period: String,
    /// The limit.
    pub limit_usd: f64,
    /// What "Allow more" added this period.
    pub extra_usd: f64,
    /// Spent.
    pub spent_usd: f64,
    /// State.
    pub state: SpendingState,
    /// A Bot month's start.
    pub period_start: Option<f64>,
    /// A Bot month's end.
    pub period_end: Option<f64>,
}

/// Records spend and grants "Allow $X more".
pub trait SpendingPort: Send + Sync {
    /// Records one response's spend with its dispatch receipt.
    fn record_response(&self, spend: &ResponseSpend) -> Result<(), PortError>;
    /// "Allow $X more" for this period.
    fn allow_more(&self, owner: &UsageOwner, extra_usd: f64) -> Result<SpendingStatusView, PortError>;
    /// Whether a dispatch was already recorded (receipts survive restarts).
    fn has_dispatch_receipt(&self, dispatch_id: &str) -> bool;
    /// `refusal(owner)`: why the owner's spending limit admits no further request now. An error
    /// means the limit cannot be read, or the last request's cost is unknown.
    fn refusal(&self, _owner: &UsageOwner) -> Result<Option<String>, PortError> {
        Ok(None)
    }
}

/// `UsageLimitWaitView`: a reply waiting for a provider usage limit.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLimitWaitView {
    /// Owner.
    pub owner: UsageOwner,
    /// Provider name as shown.
    pub provider_label: String,
    /// Model id.
    pub model_id: String,
    /// Epoch ms of the next try.
    pub next_try_at: f64,
    /// Epoch ms the provider said the limit resets.
    pub reset_at: Option<f64>,
    /// A test request is out now.
    pub trying: bool,
}

/// The notice a refused admission shows.
#[derive(Debug, Clone, PartialEq)]
pub enum LimitNotice {
    /// A spending limit was reached ("Allow $X more").
    Spending(SpendingStatusView),
    /// A provider usage limit is in effect.
    UsageLimit(UsageLimitWaitView),
}

/// Turn admission against usage and spending limits.
pub trait LimitsPort: Send + Sync {
    /// `None` admits the turn; otherwise the notice to show.
    fn check_admission(&self, owner: &UsageOwner, provider_id: &str, model: &str) -> Option<LimitNotice>;
}

/// One remembered fact.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryFact {
    /// Fact id.
    pub id: String,
    /// The fact.
    pub text: JsString,
    /// Epoch milliseconds it was last updated.
    pub updated_at: f64,
}

/// Which memory a turn reads.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MemoryScope {
    /// The person's global memory.
    Global,
    /// A workspace's memory.
    Workspace(String),
    /// A Bot's memory.
    Bot(String),
}

/// Reads remembered facts for the frozen-state prompt tail.
pub trait MemoryFactsPort: Send + Sync {
    /// The facts of `scope`, oldest first.
    fn facts(&self, scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError>;
}
