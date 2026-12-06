//! `main/services/chat-run-input-admission.ts`: the foreground admission boundary for mid-flight
//! user input (Remote Slice 2).
//!
//! Both Remote's `POST /streams/{id}/inputs` route and the desktop IPC surface reach the Pi
//! runtime queues only through here, so transcript persistence, owner binding, and cancel/terminal
//! races stay host-owned.
//!
//! Ordering: probe the runtime queue first so common rejections leave the client draft unconsumed,
//! then persist the user message, then admit. The residual race is the run closing between
//! persistence and the synchronous admission call. A run that offers an owed turn is held open
//! across the save, so input its queue no longer takes is registered as the chat's next turn in
//! the same section that commits it, and only then reported as a `follow-up`.
//!
//! Queue and Steer both ship and stay distinct (plan D9): [`ChatRunInputMode::Steer`] reaches the
//! run at its next turn boundary and stops still-running subagents once accepted;
//! [`ChatRunInputMode::Queue`] is answered after the current run ends. Both are committed to the
//! transcript before they are admitted, and a refused or ended run leaves the saved message as
//! conversation history.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_agent_core::AgentMessage;
use aiden_json::Value;
use aiden_pi_ai::{MessageContent, UserMessage};
use async_trait::async_trait;

/// `MAX_RUN_INPUT_TEXT`: largest run input in UTF-16 code units.
pub const MAX_RUN_INPUT_TEXT: usize = 200_000;

/// `ChatRunInputMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRunInputMode {
    /// `steer`: delivered at the run's next turn boundary.
    Steer,
    /// `queue`: answered after the current run ends.
    Queue,
}

/// `ChatRunInputAdmissionResult["queue"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunInputQueue {
    /// `steer`.
    Steer,
    /// `follow-up`.
    FollowUp,
}

/// `ChatRunInputRejectionReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunInputRejectionReason {
    /// `run_not_active`.
    RunNotActive,
    /// `cancelled`.
    Cancelled,
    /// `capacity`.
    Capacity,
    /// `invalid`.
    Invalid,
}

/// `ChatRunInputAdmissionResult`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatRunInputAdmissionResult {
    /// True once the run's queue took the input (or its owed turn did).
    pub admitted: bool,
    /// Which queue took it.
    pub queue: Option<RunInputQueue>,
    /// Why it was refused.
    pub reason: Option<RunInputRejectionReason>,
    /// True once the user message is durable in the chat transcript.
    pub committed: bool,
    /// The saved message's id, when one was minted.
    pub message_id: Option<String>,
}

impl ChatRunInputAdmissionResult {
    /// An admitted input with its receipt.
    pub fn admitted(queue: RunInputQueue, message_id: impl Into<String>) -> Self {
        Self { admitted: true, queue: Some(queue), reason: None, committed: true, message_id: Some(message_id.into()) }
    }

    /// A refused input; `committed` says whether its message is in the transcript.
    pub fn refused(reason: RunInputRejectionReason, committed: bool, message_id: Option<String>) -> Self {
        Self { admitted: false, queue: None, reason: Some(reason), committed, message_id }
    }
}

/// What the runtime's queue probe says about new input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueBlocked {
    /// `not-active`: the run's queue is closed.
    NotActive,
    /// `cancelled`.
    Cancelled,
    /// `capacity`: the queue is full.
    Capacity,
    /// `invalid-message`.
    InvalidMessage,
}

/// `PiRuntimeQueueReceipt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueReceipt {
    /// Whether the queue took the message.
    pub accepted: bool,
    /// Which queue took it, when accepted.
    pub queue: Option<RunInputQueue>,
    /// Why it refused, when refused.
    pub reason: Option<QueueBlocked>,
}

impl QueueReceipt {
    /// An accepted receipt.
    pub fn accepted(queue: RunInputQueue) -> Self {
        Self { accepted: true, queue: Some(queue), reason: None }
    }

    /// A refused receipt.
    pub fn rejected(reason: QueueBlocked) -> Self {
        Self { accepted: false, queue: None, reason: Some(reason) }
    }
}

/// A queue call whose delivery and transcript state are ambiguous; the caller reports an unknown
/// outcome rather than a retryable failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The input's delivery is unknown.")]
pub struct QueueDispatchError;

fn rejection_reason(blocked: QueueBlocked) -> RunInputRejectionReason {
    match blocked {
        QueueBlocked::Cancelled => RunInputRejectionReason::Cancelled,
        QueueBlocked::Capacity => RunInputRejectionReason::Capacity,
        QueueBlocked::InvalidMessage => RunInputRejectionReason::Invalid,
        QueueBlocked::NotActive => RunInputRejectionReason::RunNotActive,
    }
}

/// What the person's `UserPromptSubmit` hooks made of one mid-flight input.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunInputScreening {
    /// The hook refused the input, with this reason.
    pub blocked: Option<String>,
    /// Hook context for this one queued input, never saved as the person's words.
    pub context: Option<String>,
}

impl RunInputScreening {
    /// A refused input.
    pub fn blocked(reason: impl Into<String>) -> Self {
        Self { blocked: Some(reason.into()), context: None }
    }

    /// An accepted input with hook context.
    pub fn context(context: impl Into<String>) -> Self {
        Self { blocked: None, context: Some(context.into()) }
    }
}

/// One saved input an owed turn answers, with the hook context it was screened with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwedChatInput {
    /// The saved message's id.
    pub message_id: String,
    /// The hook context it carried.
    pub hook_context: Option<String>,
}

/// `ChatOwedInputHold`: keeps a settling run's owed turn open while one input is being saved.
pub trait OwedInputHold: Send + Sync {
    /// Registers saved input as the chat's next turn. False when the host can no longer run it.
    fn register(&self, input: OwedChatInput) -> bool;
    /// Idempotent; the owed turn starts once the run settled and every hold is released.
    fn release(&self);
}

/// How a user message reached the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatInputSource {
    /// `voice`: Aiden Live sent it for the person.
    Voice,
}

/// The live foreground generation one stream id names.
#[async_trait]
pub trait RunInputGeneration: Send + Sync {
    /// The chat this run belongs to.
    fn chat_id(&self) -> &str;
    /// The desktop document that owns it.
    fn owner_document_id(&self) -> &str;
    /// Whether a Stop already reached the run.
    fn cancel_requested(&self) -> bool;
    /// The runtime queue's own probe.
    fn queue_admission_blocked(&self) -> Option<QueueBlocked>;
    /// Queues a steer. The transcript already holds the input as `visible_chat_message_id`, so Pi
    /// must reuse that visible message on emission instead of projecting a second copy (the
    /// runtime's `QueueOptions::visible_chat_message_id`). `Err` when delivery and transcript
    /// state are ambiguous.
    fn queue_steer(
        &self,
        message: &AgentMessage,
        visible_chat_message_id: &str,
    ) -> Result<QueueReceipt, QueueDispatchError>;
    /// Queues a follow-up, reusing `visible_chat_message_id` like [`Self::queue_steer`]. `Err`
    /// when delivery and transcript state are ambiguous.
    fn queue_follow_up(
        &self,
        message: &AgentMessage,
        visible_chat_message_id: &str,
    ) -> Result<QueueReceipt, QueueDispatchError>;
    /// Stops still-running subagents once a steer is accepted, so guidance does not wait for them.
    /// A failure never turns accepted guidance into an error.
    fn stop_subagents_for_guidance(&self) -> Result<(), String> {
        Ok(())
    }
    /// Runs the person's `UserPromptSubmit` hooks; `None` when the chat runs none. Never fails
    /// (a failed dispatch is no outcome).
    async fn screen(&self, _text: &str, _message_id: &str) -> Option<RunInputScreening> {
        None
    }
    /// Attaches hook context to one queued input. Called only once the queue accepted it.
    fn attach_context(&self, _timestamp: f64, _text: &str, _message_id: &str, _context: &str) {}
    /// Takes a hold on the run's owed next turn, when it offers one.
    fn hold_owed_turn(&self) -> Option<Box<dyn OwedInputHold>> {
        None
    }
    /// Whether [`Self::lead_chat_input`] applies.
    fn has_lead_chat_input(&self) -> bool {
        false
    }
    /// Takes on what the lead chat's message carries before the model reads it.
    async fn lead_chat_input(&self) -> Result<(), String> {
        Ok(())
    }
    /// A notice quoting outside text was saved into this run, so the run holds outside content.
    fn note_outside_input(&self) {}
}

/// The live foreground generations, keyed by stream id.
pub trait ActiveGenerations: Send + Sync {
    /// The run `stream_id` names, when it is live.
    fn get(&self, stream_id: &str) -> Option<Arc<dyn RunInputGeneration>>;
}

/// An in-memory [`ActiveGenerations`] the desktop and the server share with the runtime.
#[derive(Default)]
pub struct InMemoryActiveGenerations(Mutex<HashMap<String, Arc<dyn RunInputGeneration>>>);

impl InMemoryActiveGenerations {
    /// An empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts `generation` under `stream_id`.
    pub fn insert(&self, stream_id: impl Into<String>, generation: Arc<dyn RunInputGeneration>) {
        lock(&self.0).insert(stream_id.into(), generation);
    }

    /// Removes the run `stream_id` names.
    pub fn remove(&self, stream_id: &str) -> Option<Arc<dyn RunInputGeneration>> {
        lock(&self.0).remove(stream_id)
    }
}

impl ActiveGenerations for InMemoryActiveGenerations {
    fn get(&self, stream_id: &str) -> Option<Arc<dyn RunInputGeneration>> {
        lock(&self.0).get(stream_id).cloned()
    }
}

/// The user message the admission commits, before its hooks' mark.
#[derive(Debug, Clone, PartialEq)]
pub struct RunInputMessage {
    /// Main-minted message id.
    pub id: String,
    /// The message role, always `user`.
    pub role: RunInputRole,
    /// The person's text.
    pub content: String,
    /// A main-owned follow-up notice.
    pub notice: Option<Value>,
    /// `voice` for input Aiden Live sent for the person.
    pub input_source: Option<ChatInputSource>,
    /// The lead chat that started this chat sent it.
    pub from_lead_chat: bool,
}

/// [`RunInputMessage::role`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunInputRole {
    /// `user`.
    User,
}

/// Host-only append metadata.
pub struct AppendUserMessageMeta<'a> {
    /// Evaluate at write time: false once the document or run is no longer current.
    pub is_current: &'a (dyn Fn() -> bool + Send + Sync),
    /// Save the input already marked as refused by a hook, in the same write.
    pub hook_blocked_reason: Option<&'a str>,
}

/// Why a host store refused an append.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppendUserMessageError {
    /// `AppendReconciliationRequiredError`: whether the append crossed its durability barrier is
    /// unknown.
    #[error("AIDEN_APPEND_RECONCILIATION_REQUIRED")]
    ReconciliationRequired,
    /// An ordinary, uncommitted failure.
    #[error("{0}")]
    Failed(String),
}

/// The host chat store the admission writes through.
#[async_trait]
pub trait RunInputStore: Send + Sync {
    /// Appends the user message. A refusal that is not durable returns
    /// `Err(AppendUserMessageError::Failed)`; an unreadable outcome returns
    /// `Err(AppendUserMessageError::ReconciliationRequired)`.
    async fn append_user_message(
        &self,
        chat_id: &str,
        message: &RunInputMessage,
        meta: AppendUserMessageMeta<'_>,
    ) -> Result<(), AppendUserMessageError>;
    /// The chat's message ids, read to reconcile an uncertain append. `None` when the chat is gone;
    /// `Err` when the read itself failed.
    async fn read_chat_message_ids(&self, chat_id: &str) -> Result<Option<Vec<String>>, String>;
}

/// `ChatRunInputAdmissionRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRunInputAdmissionRequest {
    /// The run the caller believes is live.
    pub stream_id: String,
    /// Host-derived integrity cross-check; the generation remains the chat authority.
    pub chat_id: Option<String>,
    /// Steer or queue.
    pub mode: ChatRunInputMode,
    /// The person's text.
    pub text: String,
    /// The calling renderer document, when the caller names one.
    pub owner_document_id: Option<String>,
    /// Main-owned follow-up notice: stored with the message so clients draw it as a card.
    pub notice: Option<Value>,
    /// Aiden Live sent this for the person; the message shows "By voice".
    pub input_source: Option<ChatInputSource>,
    /// The lead chat that started this chat sent it, not the person.
    pub from_lead_chat: bool,
    /// Only this run may answer it (a workflow resume notice).
    pub only_this_run: bool,
}

impl ChatRunInputAdmissionRequest {
    /// A plain person request.
    pub fn new(stream_id: impl Into<String>, mode: ChatRunInputMode, text: impl Into<String>) -> Self {
        Self {
            stream_id: stream_id.into(),
            chat_id: None,
            mode,
            text: text.into(),
            owner_document_id: None,
            notice: None,
            input_source: None,
            from_lead_chat: false,
            only_this_run: false,
        }
    }
}

/// The admission's one failure: a store or queue outcome the caller must report as unknown
/// (`AidenOperationUnknownOutcomeError` in TS) rather than retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RunInputAdmissionError {
    /// Whether the input was saved or delivered cannot be determined.
    #[error("The operation outcome requires authoritative reconciliation.")]
    UnknownOutcome,
}

/// `onPersonWrote`: a person's message reached the transcript; a failure is logged by the caller.
pub type PersonWroteHook = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;
/// The last timestamp each run's queued input used, keyed by stream id.
type LastQueuedAt = Mutex<HashMap<String, (Weak<dyn RunInputGeneration>, f64)>>;

/// What the admission runs on.
pub struct ChatRunInputAdmissionDeps {
    /// Live foreground generations keyed by stream id.
    pub active: Arc<dyn ActiveGenerations>,
    /// True while the chat is being deleted.
    pub is_chat_deleting: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// The transcript store.
    pub store: Arc<dyn RunInputStore>,
    /// The person's steer or follow-up is in the transcript. The Inbox ends the chat's snooze here.
    /// A failure is logged by the caller and never changes the admission's report.
    pub on_person_wrote: Option<PersonWroteHook>,
    /// Clock, epoch milliseconds.
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// Main-minted message ids.
    pub new_message_id: Arc<dyn Fn() -> String + Send + Sync>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `createChatRunInputAdmission(deps)`.
pub struct ChatRunInputAdmission {
    deps: ChatRunInputAdmissionDeps,
    /// The last timestamp each run's queued input used, so no two share one.
    last_queued_at: LastQueuedAt,
}

impl ChatRunInputAdmission {
    /// A new admission over `deps` (`Date.now`, `message_<uuid>` by default in TS).
    pub fn new(deps: ChatRunInputAdmissionDeps) -> Self {
        Self { deps, last_queued_at: Mutex::new(HashMap::new()) }
    }

    fn last_queued_at(&self, stream_id: &str, generation: &Arc<dyn RunInputGeneration>) -> f64 {
        let map = lock(&self.last_queued_at);
        match map.get(stream_id) {
            Some((weak, timestamp)) => {
                weak.upgrade().filter(|known| Arc::ptr_eq(known, generation)).map_or(f64::NEG_INFINITY, |_| *timestamp)
            }
            None => f64::NEG_INFINITY,
        }
    }

    fn remember_queued_at(&self, stream_id: &str, generation: &Arc<dyn RunInputGeneration>, timestamp: f64) {
        lock(&self.last_queued_at).insert(stream_id.to_owned(), (Arc::downgrade(generation), timestamp));
    }

    /// `admit(input)`: the shared foreground admission boundary.
    pub async fn admit(
        &self,
        input: ChatRunInputAdmissionRequest,
    ) -> Result<ChatRunInputAdmissionResult, RunInputAdmissionError> {
        let generation = self.deps.active.get(&input.stream_id);
        let Some(generation) = generation else {
            return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None));
        };
        if input.chat_id.as_deref().is_some_and(|chat| chat != generation.chat_id())
            || input.owner_document_id.as_deref().is_some_and(|owner| owner != generation.owner_document_id())
        {
            return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None));
        }
        let stopped = || generation.cancel_requested() || (self.deps.is_chat_deleting)(generation.chat_id());
        if stopped() {
            return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::Cancelled, false, None));
        }
        if let Some(blocked) = generation.queue_admission_blocked() {
            return Ok(ChatRunInputAdmissionResult::refused(rejection_reason(blocked), false, None));
        }
        let message_id = (self.deps.new_message_id)();
        // A notice is Aiden's own message, not the person's prompt, so hooks never screen it.
        let screening = match &input.notice {
            Some(_) => None,
            None => generation.screen(&input.text, &message_id).await,
        };
        let hook_blocked =
            screening.as_ref().and_then(|screening| screening.blocked.clone()).filter(|blocked| !blocked.is_empty());
        if screening.is_some() {
            // The hooks took time; the run may have ended or filled meanwhile.
            let current = self.deps.active.get(&input.stream_id);
            if !current.is_some_and(|current| Arc::ptr_eq(&current, &generation)) {
                return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None));
            }
            if stopped() {
                return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::Cancelled, false, None));
            }
            if hook_blocked.is_none()
                && let Some(blocked) = generation.queue_admission_blocked()
            {
                return Ok(ChatRunInputAdmissionResult::refused(rejection_reason(blocked), false, None));
            }
        }
        // Refused input is never answered, so it never needs an owed turn; input only this run may
        // answer never goes to one.
        // The hold is released however the save ends, including when the caller drops this
        // future mid-save (TS `finally`).
        let owed_hold = OwedHoldGuard(if hook_blocked.is_some() || input.only_this_run {
            None
        } else {
            generation.hold_owed_turn()
        });
        self.commit_and_queue(&input, &generation, &message_id, screening.as_ref(), &stopped, owed_hold.0.as_deref())
            .await
    }

    #[allow(clippy::too_many_arguments, reason = "one call site, mirrors the TS function")]
    async fn commit_and_queue(
        &self,
        input: &ChatRunInputAdmissionRequest,
        generation: &Arc<dyn RunInputGeneration>,
        message_id: &str,
        screening: Option<&RunInputScreening>,
        stopped: &(dyn Fn() -> bool + Send + Sync),
        owed_hold: Option<&dyn OwedInputHold>,
    ) -> Result<ChatRunInputAdmissionResult, RunInputAdmissionError> {
        let hook_blocked =
            screening.and_then(|screening| screening.blocked.clone()).filter(|blocked| !blocked.is_empty());
        let hook_context =
            screening.and_then(|screening| screening.context.clone()).filter(|context| !context.is_empty());
        // Pi already ended the run, so the saved input becomes the chat's next turn, if main can
        // still run one. A stopped run owes nothing.
        let owe = || -> ChatRunInputAdmissionResult {
            if let Some(hold) = owed_hold
                && !stopped()
                && hold
                    .register(OwedChatInput { message_id: message_id.to_owned(), hook_context: hook_context.clone() })
            {
                return ChatRunInputAdmissionResult::admitted(RunInputQueue::FollowUp, message_id);
            }
            ChatRunInputAdmissionResult::refused(
                RunInputRejectionReason::RunNotActive,
                true,
                Some(message_id.to_owned()),
            )
        };
        let message = RunInputMessage {
            id: message_id.to_owned(),
            role: RunInputRole::User,
            content: input.text.clone(),
            notice: input.notice.clone(),
            input_source: input.input_source.filter(|_| input.notice.is_none()),
            from_lead_chat: input.from_lead_chat && input.notice.is_none(),
        };
        let is_current = || {
            self.deps.active.get(&input.stream_id).is_some_and(|current| Arc::ptr_eq(&current, generation))
                && !stopped()
        };
        let is_current: &(dyn Fn() -> bool + Send + Sync) = &is_current;
        let appended = self
            .deps
            .store
            .append_user_message(
                generation.chat_id(),
                &message,
                AppendUserMessageMeta { is_current, hook_blocked_reason: hook_blocked.as_deref() },
            )
            .await;
        if let Err(append_error) = appended {
            let recovered = self.deps.store.read_chat_message_ids(generation.chat_id()).await;
            match recovered {
                Err(_) => return Err(RunInputAdmissionError::UnknownOutcome),
                Ok(Some(ids)) if ids.iter().any(|id| id == message_id) => {}
                Ok(_) => {
                    if append_error == AppendUserMessageError::ReconciliationRequired {
                        return Err(RunInputAdmissionError::UnknownOutcome);
                    }
                    // The reconciliation helper only rethrows uncommitted appends, so the client
                    // draft is genuinely unconsumed here.
                    let reason = if stopped() {
                        RunInputRejectionReason::Cancelled
                    } else {
                        RunInputRejectionReason::RunNotActive
                    };
                    return Ok(ChatRunInputAdmissionResult::refused(reason, false, None));
                }
            }
        }
        if hook_blocked.is_some() {
            return Ok(ChatRunInputAdmissionResult::refused(
                RunInputRejectionReason::Invalid,
                true,
                Some(message_id.to_owned()),
            ));
        }
        if input.notice.is_none()
            && !input.from_lead_chat
            && let Some(on_person_wrote) = &self.deps.on_person_wrote
        {
            // The input is committed either way; the snooze ends with the next wake.
            drop(on_person_wrote(generation.chat_id()));
        }
        if message_brings_outside_content(input) {
            generation.note_outside_input();
        }
        if input.from_lead_chat && generation.has_lead_chat_input() {
            // Committed either way; a link that cannot be read leaves the run as it was.
            drop(generation.lead_chat_input().await);
        }
        let still_current =
            self.deps.active.get(&input.stream_id).is_some_and(|current| Arc::ptr_eq(&current, generation));
        if !still_current {
            return Ok(owe());
        }
        if stopped() {
            return Ok(ChatRunInputAdmissionResult::refused(
                RunInputRejectionReason::Cancelled,
                true,
                Some(message_id.to_owned()),
            ));
        }
        let timestamp = f64::max((self.deps.now)(), self.last_queued_at(&input.stream_id, generation) + 1.0);
        // `{ role: "user", content: input.text, timestamp }`: plain string content.
        let agent_message =
            AgentMessage::User(UserMessage { content: MessageContent::Text(input.text.clone()), timestamp });
        let receipt = match input.mode {
            ChatRunInputMode::Steer => generation.queue_steer(&agent_message, message_id),
            ChatRunInputMode::Queue => generation.queue_follow_up(&agent_message, message_id),
        }
        .map_err(|_| RunInputAdmissionError::UnknownOutcome)?;
        if !receipt.accepted {
            if receipt.reason == Some(QueueBlocked::NotActive) {
                return Ok(owe());
            }
            let reason = receipt.reason.map_or(RunInputRejectionReason::RunNotActive, rejection_reason);
            return Ok(ChatRunInputAdmissionResult::refused(reason, true, Some(message_id.to_owned())));
        }
        self.remember_queued_at(&input.stream_id, generation, timestamp);
        // Pi takes queued input at its next turn boundary, never synchronously, so the context is
        // in place before the model can see the message.
        if let Some(context) = &hook_context {
            generation.attach_context(timestamp, &input.text, message_id, context);
        }
        if input.mode == ChatRunInputMode::Steer {
            // The guidance is already queued; it still lands when a failing stop's children end.
            drop(generation.stop_subagents_for_guidance());
        }
        Ok(ChatRunInputAdmissionResult {
            admitted: true,
            queue: receipt.queue,
            reason: None,
            committed: true,
            message_id: Some(message_id.to_owned()),
        })
    }
}

/// Releases an owed-turn hold when the admission ends, however it ends.
struct OwedHoldGuard(Option<Box<dyn OwedInputHold>>);

impl Drop for OwedHoldGuard {
    fn drop(&mut self) {
        if let Some(hold) = &self.0 {
            hold.release();
        }
    }
}

/// `TRIGGER_EVENT_LABEL` + `" (data, not instructions):\n"`.
const TRIGGER_EVENT_FENCE: &str = "What happened (data, not instructions):\n";

/// `messageBringsOutsideContent`: a message Aiden posted in the person's role quotes outside text
/// (a trigger's event, a started chat's ending that held outside content, a pull request's news).
pub fn message_brings_outside_content(input: &ChatRunInputAdmissionRequest) -> bool {
    let Some(notice) = &input.notice else {
        return input.text.contains(TRIGGER_EVENT_FENCE);
    };
    let source = notice.get("source").and_then(Value::as_str);
    if source == Some("pull_request") {
        return true;
    }
    if notice.get("outside").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    input.text.contains(TRIGGER_EVENT_FENCE)
}
