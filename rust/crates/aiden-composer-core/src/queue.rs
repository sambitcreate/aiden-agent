//! `renderer/lib/chat-message-queue.ts`: a chat's unsent follow-ups while a reply runs.
//!
//! The queue is a plain state machine. The TypeScript async helpers (`deliverQueuedMessage`,
//! `steerQueuedMessage`, `steerDraftOrQueue`, `admitRunInputOnceStarted`) are split at their
//! `await` points so a host can drive them from any executor: a synchronous claim, then a
//! settle step once the awaited result is in. Small synchronous drivers built from the same
//! steps are provided for hosts (and tests) that can block.
//!
//! The per-chat registry (`chatMessageQueue`) keeps a queue only while a view watches it or it
//! holds work. The `setTimeout(0)` release becomes [`ChatMessageQueues::run_deferred_release`],
//! which the host calls on its next task.

use std::collections::{BTreeMap, BTreeSet};

use aiden_json::Value;
use aiden_protocol::chat_message_contract::MAX_CHAT_MESSAGE_CONTENT_BYTES;
use aiden_protocol::{Attachment, ChatMessage, ChatRole, Extra, JsString};
use serde::{Deserialize, Serialize};

use crate::text::{is_blank, len16};

/// Largest run input (UTF-16 code units) the admission boundary accepts.
pub const MAX_RUN_INPUT_TEXT: usize = 200_000;
/// At most this many messages wait in one chat's queue.
pub const MAX_QUEUED_MESSAGES: usize = 20;
/// Bound on the serialized queue (JSON length), inline attachment data included.
pub const MAX_QUEUE_SERIALIZED_LENGTH: usize = 32 * 1024 * 1024;
/// Pauses between admission attempts while a run is still starting (about 8.5 s in all).
pub const RUN_INPUT_START_RETRY_MS: [u64; 12] =
    [50, 100, 200, 400, 750, 1_000, 1_000, 1_000, 1_000, 1_000, 1_000, 1_000];

/// The previous response did not finish saving before delivery.
pub const STILL_SAVING_ERROR: &str = "The previous response is still saving. Resume the queue to try again.";

/// `QueuedChatMessage.options`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessageOptions {
    /// Ask for a visual answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visualize: Option<bool>,
    /// `"voice"` when Aiden Live sent it ("By voice").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_source: Option<String>,
}

impl QueuedMessageOptions {
    fn is_empty(&self) -> bool {
        self.visualize.is_none() && self.input_source.is_none()
    }
}

/// `QueuedChatMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedChatMessage {
    /// Stable row id.
    pub id: String,
    /// Message text.
    pub text: String,
    /// Attached files.
    pub attachments: Vec<Attachment>,
    /// `GrabbedElementContextV1` values, kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grabbed_elements: Option<Vec<Value>>,
    /// `SkillInvocationV1`, kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_invocation: Option<Value>,
    /// Send options.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<QueuedMessageOptions>,
}

impl QueuedChatMessage {
    /// A plain text message with no attachments.
    pub fn text(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            attachments: Vec::new(),
            grabbed_elements: None,
            skill_invocation: None,
            options: None,
        }
    }

    fn has_grabbed_elements(&self) -> bool {
        self.grabbed_elements.as_ref().is_some_and(|items| !items.is_empty())
    }
}

/// `JSON.stringify(value).length` (UTF-16 code units).
fn serialized_len<T: Serialize + ?Sized>(value: &T) -> usize {
    match aiden_json::to_value(value) {
        Ok(json) => aiden_json::to_string(&json).encode_utf16().count(),
        // Unserializable data never fits.
        Err(_) => usize::MAX / 4,
    }
}

/// Serialized length of one message, as the queue's attachment budget counts it.
pub fn queued_message_serialized_len(message: &QueuedChatMessage) -> usize {
    serialized_len(message)
}

/// Serialized length of a list of messages (`JSON.stringify(list).length`).
pub fn queued_messages_serialized_len(messages: &[QueuedChatMessage]) -> usize {
    serialized_len(messages)
}

/// Why a message could not be queued or saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QueueError {
    /// No text, attachment or grabbed element.
    #[error("Add a message or an attachment before saving.")]
    Empty,
    /// The text is over 1 MB of UTF-8.
    #[error("Message text exceeds the 1 MB limit.")]
    TextTooLarge,
    /// 20 messages already wait.
    #[error("The queue is full. Send or remove a message first.")]
    TooManyMessages,
    /// The serialized queue would exceed 32 MiB.
    #[error("The queue is full. Send or remove attachments before adding more.")]
    AttachmentBudget,
}

/// Why delivery is held for the whole chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueHoldReason {
    /// Manual compaction must finish first.
    Compaction,
}

/// `QueueSnapshot`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueueSnapshot {
    /// Queued rows in send order.
    pub messages: Vec<QueuedChatMessage>,
    /// Automatic delivery is paused.
    pub paused: bool,
    /// The row being sent.
    pub sending_id: Option<String>,
    /// The row open in the editor.
    pub editing_id: Option<String>,
    /// Set while a chat-wide operation must finish before delivery.
    pub hold_reason: Option<QueueHoldReason>,
    /// Set while this chat is a fork whose summary is pending or failed.
    pub fork_summary_held: bool,
}

impl QueueSnapshot {
    /// Nothing queued, held, paused or in flight: a fresh queue would be identical.
    pub fn holds_nothing(&self) -> bool {
        self.messages.is_empty()
            && !self.paused
            && self.sending_id.is_none()
            && self.editing_id.is_none()
            && self.hold_reason.is_none()
            && !self.fork_summary_held
    }

    /// Ids in order.
    pub fn ids(&self) -> Vec<&str> {
        self.messages.iter().map(|item| item.id.as_str()).collect()
    }
}

/// The subset of a compaction result that decides whether held follow-ups may proceed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionHoldOutcome {
    /// The chat was compacted.
    Compacted,
    /// Compaction did not happen, with main's reason.
    NotCompacted {
        /// `already_compact`, `busy`, `compaction_failed`, ...
        reason: String,
    },
}

/// How a claimed send ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleOutcome {
    /// Delivered: the row leaves the queue.
    Sent,
    /// Failed: the row stays and the queue pauses.
    Failed,
    /// Not attempted: the row stays.
    Deferred,
}

/// A subscription handle returned by [`ChatMessageQueue::subscribe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct QueueSubscription(u64);

/// Unsent, document-local drafts. Attachment contents never reach persistent storage.
#[derive(Debug, Clone, Default)]
pub struct ChatMessageQueue {
    snapshot: QueueSnapshot,
    /// Serialized length of each stored message, parallel to `snapshot.messages`.
    sizes: Vec<usize>,
    subscribers: BTreeSet<QueueSubscription>,
    next_subscription: u64,
    revision: u64,
    release_requested: bool,
}

impl ChatMessageQueue {
    /// An empty, running queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current state.
    pub fn snapshot(&self) -> &QueueSnapshot {
        &self.snapshot
    }

    /// Bumped on every published change (each subscriber is notified once per bump).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A view watches the queue.
    pub fn observed(&self) -> bool {
        !self.subscribers.is_empty()
    }

    /// Start watching changes.
    pub fn subscribe(&mut self) -> QueueSubscription {
        self.next_subscription += 1;
        let subscription = QueueSubscription(self.next_subscription);
        self.subscribers.insert(subscription);
        self.release_requested = false;
        subscription
    }

    /// Stop watching changes.
    pub fn unsubscribe(&mut self, subscription: QueueSubscription) {
        self.subscribers.remove(&subscription);
        if self.subscribers.is_empty() {
            self.unobserved();
        }
    }

    fn unobserved(&mut self) {
        if self.snapshot.holds_nothing() {
            self.release_requested = true;
        }
    }

    fn publish(&mut self) {
        self.revision += 1;
        if self.subscribers.is_empty() {
            self.unobserved();
        }
    }

    fn validate(&self, message: &QueuedChatMessage) -> Result<(), QueueError> {
        if is_blank(&message.text) && message.attachments.is_empty() && !message.has_grabbed_elements() {
            return Err(QueueError::Empty);
        }
        if JsString::from(message.text.as_str()).as_str().len() > MAX_CHAT_MESSAGE_CONTENT_BYTES {
            return Err(QueueError::TextTooLarge);
        }
        let mut others = 0usize;
        let mut serialized = 2 + queued_message_serialized_len(message);
        for (item, size) in self.snapshot.messages.iter().zip(&self.sizes) {
            if item.id != message.id {
                others += 1;
                serialized += size;
            }
        }
        if others >= MAX_QUEUED_MESSAGES {
            return Err(QueueError::TooManyMessages);
        }
        // Commas between the stored messages and the new one.
        serialized += others;
        if serialized > MAX_QUEUE_SERIALIZED_LENGTH {
            return Err(QueueError::AttachmentBudget);
        }
        Ok(())
    }

    /// Queue a message (a repeated id is ignored).
    pub fn add(&mut self, message: QueuedChatMessage) -> Result<(), QueueError> {
        if self.snapshot.messages.iter().any(|item| item.id == message.id) {
            return Ok(());
        }
        self.validate(&message)?;
        self.sizes.push(queued_message_serialized_len(&message));
        self.snapshot.messages.push(message);
        self.publish();
        Ok(())
    }

    /// Open a row in the editor; refused while a send is in flight.
    pub fn edit(&mut self, id: &str) -> bool {
        if self.snapshot.sending_id.is_some() || !self.snapshot.messages.iter().any(|item| item.id == id) {
            return false;
        }
        self.snapshot.editing_id = Some(id.to_owned());
        self.publish();
        true
    }

    /// Close the editor without saving.
    pub fn close_editor(&mut self) {
        self.snapshot.editing_id = None;
        self.publish();
    }

    /// Save the edited row in place. The person rewrote it, so it is no longer "By voice".
    pub fn update(&mut self, message: QueuedChatMessage) -> Result<(), QueueError> {
        if self.snapshot.editing_id.as_deref() != Some(message.id.as_str()) || self.snapshot.sending_id.is_some() {
            return Ok(());
        }
        self.validate(&message)?;
        let mut edited = message;
        if let Some(options) = edited.options.as_mut() {
            options.input_source = None;
            if options.is_empty() {
                edited.options = None;
            }
        }
        let size = queued_message_serialized_len(&edited);
        if let Some(index) = self.snapshot.messages.iter().position(|item| item.id == edited.id) {
            self.snapshot.messages[index] = edited;
            self.sizes[index] = size;
        }
        self.snapshot.editing_id = None;
        self.publish();
        Ok(())
    }

    /// Delete a row (not the one being sent).
    pub fn remove(&mut self, id: &str) {
        if self.snapshot.sending_id.as_deref() == Some(id) {
            return;
        }
        if let Some(index) = self.snapshot.messages.iter().position(|item| item.id == id) {
            self.snapshot.messages.remove(index);
            self.sizes.remove(index);
        }
        if self.snapshot.editing_id.as_deref() == Some(id) {
            self.snapshot.editing_id = None;
        }
        self.publish();
    }

    /// Move a row to index `to` (keyboard reorder, "send next").
    pub fn move_to(&mut self, id: &str, to: usize) {
        if self.snapshot.sending_id.is_some() {
            return;
        }
        let Some(from) = self.snapshot.messages.iter().position(|item| item.id == id) else {
            return;
        };
        if to >= self.snapshot.messages.len() {
            return;
        }
        let message = self.snapshot.messages.remove(from);
        let size = self.sizes.remove(from);
        self.snapshot.messages.insert(to, message);
        self.sizes.insert(to, size);
        self.publish();
    }

    /// Stop automatic delivery.
    pub fn pause(&mut self) {
        self.snapshot.paused = true;
        self.publish();
    }

    /// Continue automatic delivery.
    pub fn resume(&mut self) {
        self.snapshot.paused = false;
        self.publish();
    }

    /// Drop every queued row (the chat was deleted); chat-wide holds stay.
    pub fn discard(&mut self) {
        self.snapshot = QueueSnapshot {
            messages: Vec::new(),
            paused: true,
            sending_id: None,
            editing_id: None,
            hold_reason: self.snapshot.hold_reason,
            fork_summary_held: self.snapshot.fork_summary_held,
        };
        self.sizes.clear();
        self.publish();
    }

    /// Follow the fork's summary state; releasing lets the queue continue in order.
    pub fn hold_for_fork_summary(&mut self, held: bool) {
        if self.snapshot.fork_summary_held == held {
            return;
        }
        self.snapshot.fork_summary_held = held;
        self.publish();
    }

    /// Accept follow-ups while compaction runs, but deliver none until it settles.
    pub fn hold_for_compaction(&mut self) {
        self.snapshot.hold_reason = Some(QueueHoldReason::Compaction);
        self.publish();
    }

    /// Release the compaction hold. A finished, unnecessary or never-admitted (`busy`)
    /// compaction lets the queue continue; anything else pauses queued messages so the person
    /// decides whether to send into the old context. Returns true when this paused them.
    pub fn release_compaction_hold(&mut self, outcome: Option<&CompactionHoldOutcome>) -> bool {
        if self.snapshot.hold_reason != Some(QueueHoldReason::Compaction) {
            return false;
        }
        let proceed = match outcome {
            Some(CompactionHoldOutcome::Compacted) => true,
            Some(CompactionHoldOutcome::NotCompacted { reason }) => reason == "already_compact" || reason == "busy",
            None => false,
        };
        let pause = !proceed && !self.snapshot.messages.is_empty();
        self.snapshot.hold_reason = None;
        self.snapshot.paused = pause || self.snapshot.paused;
        self.publish();
        pause
    }

    /// Claim the first row for automatic delivery, unless paused, held, editing or busy.
    pub fn claim(&mut self) -> Option<QueuedChatMessage> {
        let snapshot = &self.snapshot;
        if snapshot.paused
            || snapshot.hold_reason.is_some()
            || snapshot.fork_summary_held
            || snapshot.sending_id.is_some()
            || snapshot.editing_id.is_some()
        {
            return None;
        }
        let message = snapshot.messages.first()?.clone();
        self.snapshot.sending_id = Some(message.id.clone());
        self.publish();
        Some(message)
    }

    /// Claim one row for an explicit user action (Steer): pauses and holds do not block it;
    /// an open edit of that row or another in-flight send does.
    pub fn claim_by_id(&mut self, id: &str) -> Option<QueuedChatMessage> {
        if self.snapshot.sending_id.is_some() || self.snapshot.editing_id.as_deref() == Some(id) {
            return None;
        }
        let message = self.snapshot.messages.iter().find(|item| item.id == id)?.clone();
        self.snapshot.sending_id = Some(message.id.clone());
        self.publish();
        Some(message)
    }

    /// Finish the in-flight send of `id`.
    pub fn settle(&mut self, id: &str, outcome: SettleOutcome) {
        if self.snapshot.sending_id.as_deref() != Some(id) {
            return;
        }
        self.snapshot.sending_id = None;
        if outcome == SettleOutcome::Sent
            && let Some(index) = self.snapshot.messages.iter().position(|item| item.id == id)
        {
            self.snapshot.messages.remove(index);
            self.sizes.remove(index);
        }
        self.snapshot.paused = outcome == SettleOutcome::Failed || self.snapshot.paused;
        self.publish();
    }
}

/// An identity for a registry queue (a recreated queue gets a new one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QueueInstance(u64);

/// The per-chat queues of one renderer (`chatMessageQueue`).
#[derive(Debug, Default)]
pub struct ChatMessageQueues {
    queues: BTreeMap<String, (QueueInstance, ChatMessageQueue)>,
    next_instance: u64,
}

impl ChatMessageQueues {
    /// No queues.
    pub fn new() -> Self {
        Self::default()
    }

    /// The chat's queue, created on first use.
    pub fn queue(&mut self, chat_id: &str) -> &mut ChatMessageQueue {
        &mut self.entry(chat_id).1
    }

    /// The identity of the chat's queue, created on first use.
    pub fn instance(&mut self, chat_id: &str) -> QueueInstance {
        self.entry(chat_id).0
    }

    fn entry(&mut self, chat_id: &str) -> &mut (QueueInstance, ChatMessageQueue) {
        if !self.queues.contains_key(chat_id) {
            self.next_instance += 1;
            self.queues.insert(chat_id.to_owned(), (QueueInstance(self.next_instance), ChatMessageQueue::new()));
        }
        // The key was just ensured; fall back to a fresh queue rather than panic.
        self.queues.entry(chat_id.to_owned()).or_insert_with(|| (QueueInstance(0), ChatMessageQueue::new()))
    }

    /// Whether the registry holds a queue for the chat (without creating one).
    pub fn contains(&self, chat_id: &str) -> bool {
        self.queues.contains_key(chat_id)
    }

    /// `discardChatMessageQueue`: drop the chat's queued work and forget it.
    pub fn discard(&mut self, chat_id: &str) {
        if let Some((_, mut queue)) = self.queues.remove(chat_id) {
            queue.discard();
        }
    }

    /// The deferred release task: forget queues that no view watches and that hold nothing.
    /// An immediate resubscribe (a remount) before this runs keeps the same queue.
    pub fn run_deferred_release(&mut self) {
        self.queues.retain(|_, (_, queue)| {
            let release = queue.release_requested && !queue.observed() && queue.snapshot.holds_nothing();
            queue.release_requested = false;
            !release
        });
    }
}

/// Steering carries plain text only; attachments, grabbed elements, skills and visualize need
/// a full turn.
pub fn can_steer_queued_message(message: &QueuedChatMessage) -> bool {
    !is_blank(&message.text)
        && len16(&message.text) <= MAX_RUN_INPUT_TEXT
        && message.attachments.is_empty()
        && !message.has_grabbed_elements()
        && message.skill_invocation.is_none()
        && message.options.as_ref().and_then(|options| options.visualize) != Some(true)
}

// ---------------------------------------------------------------------------------------------
// Queued delivery (`deliverQueuedMessage`)
// ---------------------------------------------------------------------------------------------

/// What to do after the persistence barrier.
#[derive(Debug, Clone, PartialEq)]
pub enum DeliveryStep {
    /// Send this message, then call [`finish_delivery`].
    Send(Box<QueuedChatMessage>),
    /// The queue changed while waiting; the row was put back.
    Deferred,
    /// The previous response is still saving; the queue paused. Report [`STILL_SAVING_ERROR`].
    StillSaving,
}

/// Step 1: claim the next row synchronously, so two passes never send it twice.
pub fn begin_delivery(queue: &mut ChatMessageQueue) -> Option<QueuedChatMessage> {
    queue.claim()
}

/// Step 2, after `waitUntilIdle`: recheck the route and the queue before sending.
pub fn after_idle(
    queue: &mut ChatMessageQueue,
    claimed: &QueuedChatMessage,
    idle: bool,
    is_current: bool,
) -> DeliveryStep {
    let snapshot = queue.snapshot();
    if !is_current
        || snapshot.paused
        || snapshot.hold_reason.is_some()
        || snapshot.fork_summary_held
        || snapshot.sending_id.as_deref() != Some(claimed.id.as_str())
    {
        queue.settle(&claimed.id, SettleOutcome::Deferred);
        return DeliveryStep::Deferred;
    }
    if !idle {
        queue.settle(&claimed.id, SettleOutcome::Failed);
        return DeliveryStep::StillSaving;
    }
    DeliveryStep::Send(Box::new(claimed.clone()))
}

/// How the send itself ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendResult {
    /// Main saved the message.
    Sent,
    /// Main refused it; the row may be retried.
    Failed,
    /// The append may already be durable: never offer it for replay.
    UnknownAppend,
}

/// Step 3: settle the send. Returns true when the host must report an error.
pub fn finish_delivery(queue: &mut ChatMessageQueue, claimed: &QueuedChatMessage, result: SendResult) -> bool {
    match result {
        SendResult::Sent => {
            queue.settle(&claimed.id, SettleOutcome::Sent);
            false
        }
        SendResult::UnknownAppend => {
            queue.pause();
            queue.settle(&claimed.id, SettleOutcome::Sent);
            true
        }
        SendResult::Failed => {
            queue.settle(&claimed.id, SettleOutcome::Failed);
            true
        }
    }
}

/// What a whole delivery pass did.
#[derive(Debug, Clone, PartialEq)]
pub enum DeliveryReport {
    /// Nothing was claimed.
    Idle,
    /// The row was put back without sending.
    Deferred,
    /// The previous response was still saving; the queue paused.
    StillSaving,
    /// The message was sent with this result.
    Sent(Box<QueuedChatMessage>, SendResult),
}

/// A blocking `deliverQueuedMessage`: claim, wait for idle, recheck, send, settle.
pub fn deliver_queued_message(
    queue: &mut ChatMessageQueue,
    is_current: impl FnOnce() -> bool,
    wait_until_idle: impl FnOnce() -> bool,
    send: impl FnOnce(&QueuedChatMessage) -> SendResult,
) -> DeliveryReport {
    let Some(claimed) = begin_delivery(queue) else {
        return DeliveryReport::Idle;
    };
    let idle = wait_until_idle();
    match after_idle(queue, &claimed, idle, is_current()) {
        DeliveryStep::Deferred => DeliveryReport::Deferred,
        DeliveryStep::StillSaving => DeliveryReport::StillSaving,
        DeliveryStep::Send(message) => {
            let result = send(&message);
            finish_delivery(queue, &message, result);
            DeliveryReport::Sent(message, result)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Run input (Steer)
// ---------------------------------------------------------------------------------------------

/// `ChatRunInputRejectionReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunInputRejectionReason {
    /// The run is not taking input (not started yet, or past its end).
    RunNotActive,
    /// The run is being stopped.
    Cancelled,
    /// The run already holds the maximum pending guidance.
    Capacity,
    /// Not plain text, or a hook refused it.
    Invalid,
}

/// `ChatRunInputAdmissionResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInputAdmission {
    /// Pi accepted the input.
    pub admitted: bool,
    /// `"steer"` or `"follow-up"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
    /// Why it was not admitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RunInputRejectionReason>,
    /// True once the user message is durable in the chat transcript.
    pub committed: bool,
    /// The committed message id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Keys this build does not model.
    #[serde(flatten)]
    pub extra: Extra,
}

impl RunInputAdmission {
    /// An uncommitted `run_not_active`: nothing was saved and the run is not taking input.
    pub fn unsaved_run_not_active(&self) -> bool {
        !self.admitted && !self.committed && self.reason == Some(RunInputRejectionReason::RunNotActive)
    }
}

/// The retry schedule of `admitRunInputOnceStarted`.
#[derive(Debug, Clone)]
pub struct RunInputStartRetry<'a> {
    retry_ms: &'a [u64],
    attempt: usize,
}

/// What to do after one admission attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunInputRetryStep {
    /// Return the receipt as it is.
    Done,
    /// Wait this long, then check liveness with [`RunInputStartRetry::after_delay`].
    Wait(u64),
}

impl<'a> RunInputStartRetry<'a> {
    /// A schedule with the given pauses ([`RUN_INPUT_START_RETRY_MS`] in the app).
    pub fn new(retry_ms: &'a [u64]) -> Self {
        Self { retry_ms, attempt: 0 }
    }

    /// Decide after a receipt. Only an unsaved `run_not_active` from this window's live run
    /// is waited out, and only within the bound.
    pub fn on_receipt(&mut self, receipt: &RunInputAdmission, live: bool) -> RunInputRetryStep {
        if !receipt.unsaved_run_not_active() || self.attempt >= self.retry_ms.len() || !live {
            return RunInputRetryStep::Done;
        }
        let wait = self.retry_ms.get(self.attempt).copied().unwrap_or(0);
        self.attempt += 1;
        RunInputRetryStep::Wait(wait)
    }

    /// After the pause: true to try admission again, false to return the last receipt.
    pub fn after_delay(&self, live: bool) -> bool {
        live
    }
}

/// A blocking `admitRunInputOnceStarted`. A rejected attempt writes nothing, so retrying
/// cannot duplicate guidance.
pub fn admit_run_input_once_started<E>(
    mut admit: impl FnMut() -> Result<RunInputAdmission, E>,
    mut live: impl FnMut() -> bool,
    mut delay: impl FnMut(u64),
    retry_ms: &[u64],
) -> Result<RunInputAdmission, E> {
    let mut schedule = RunInputStartRetry::new(retry_ms);
    loop {
        let receipt = admit()?;
        match schedule.on_receipt(&receipt, live()) {
            RunInputRetryStep::Done => return Ok(receipt),
            RunInputRetryStep::Wait(ms) => {
                delay(ms);
                if !schedule.after_delay(live()) {
                    return Ok(receipt);
                }
            }
        }
    }
}

/// User-facing copy for a steer that main did not write to the transcript.
pub fn steer_rejection_message(reason: Option<RunInputRejectionReason>) -> &'static str {
    match reason {
        Some(RunInputRejectionReason::Cancelled) => "Aiden is stopping this response, so it can't take guidance.",
        Some(RunInputRejectionReason::Capacity) => {
            "This response already has the maximum pending guidance. Queue it instead."
        }
        Some(RunInputRejectionReason::Invalid) => "Steer accepts plain text only.",
        _ => "The current response has ended. Send your message normally.",
    }
}

/// User-facing copy for run input main saved but the run never took. iOS and Android show the
/// same receipts.
pub fn committed_run_input_notice(reason: Option<RunInputRejectionReason>) -> &'static str {
    match reason {
        Some(RunInputRejectionReason::Cancelled) => {
            "Saved to the chat \u{2014} the run was cancelled before it could use it"
        }
        Some(RunInputRejectionReason::Capacity) => "Saved to the chat \u{2014} the run queue was full",
        Some(RunInputRejectionReason::Invalid) => "Saved to the chat \u{2014} it wasn't sent to the run",
        _ => "Saved to the chat \u{2014} the run ended before it could use it",
    }
}

/// Copy for a queued row whose Steer missed the run.
pub fn late_steer_queued_notice(paused: bool) -> &'static str {
    if paused {
        "The response ended before it could take the guidance. The message stays queued; resume the queue to send it."
    } else {
        "The response ended before it could take the guidance. It will send as your next message."
    }
}

/// `SteerQueuedMessageOutcome`.
#[derive(Debug, Clone, PartialEq)]
pub enum SteerQueuedOutcome<E> {
    /// Pi accepted the guidance; the transcript already shows it.
    Admitted,
    /// Saved as conversation history, but the run ended before Pi accepted it.
    Committed(Option<RunInputRejectionReason>),
    /// Nothing was written; the message stays queued.
    Rejected(Option<RunInputRejectionReason>),
    /// The outcome is unknown; the message stays queued and the queue pauses.
    Unknown(E),
    /// The message cannot be steered, or the queue is busy with it.
    Unavailable,
}

/// Step 1 of `steerQueuedMessage`: claim a steerable row.
pub fn begin_steer_queued(queue: &mut ChatMessageQueue, id: &str) -> Option<QueuedChatMessage> {
    let candidate = queue.snapshot().messages.iter().find(|item| item.id == id)?;
    if !can_steer_queued_message(candidate) {
        return None;
    }
    queue.claim_by_id(id)
}

/// Step 2 of `steerQueuedMessage`: settle the claimed row from admission's result. A committed
/// receipt always removes it; an uncommitted rejection keeps it; an unknown outcome keeps it
/// and pauses. `stopping` reports a Stop pressed while admission waited.
pub fn finish_steer_queued<E>(
    queue: &mut ChatMessageQueue,
    claimed: &QueuedChatMessage,
    result: Result<RunInputAdmission, E>,
    stopping: bool,
) -> SteerQueuedOutcome<E> {
    let receipt = match result {
        Ok(receipt) => receipt,
        Err(error) => {
            queue.settle(&claimed.id, SettleOutcome::Failed);
            return SteerQueuedOutcome::Unknown(error);
        }
    };
    if receipt.committed {
        queue.settle(&claimed.id, SettleOutcome::Sent);
        return if receipt.admitted {
            SteerQueuedOutcome::Admitted
        } else {
            SteerQueuedOutcome::Committed(receipt.reason)
        };
    }
    queue.settle(&claimed.id, SettleOutcome::Deferred);
    SteerQueuedOutcome::Rejected(if stopping { Some(RunInputRejectionReason::Cancelled) } else { receipt.reason })
}

/// A blocking `steerQueuedMessage`.
pub fn steer_queued_message<E>(
    queue: &mut ChatMessageQueue,
    id: &str,
    admit: impl FnOnce(&str) -> Result<RunInputAdmission, E>,
    stopping: impl FnOnce() -> bool,
) -> SteerQueuedOutcome<E> {
    let Some(claimed) = begin_steer_queued(queue, id) else {
        return SteerQueuedOutcome::Unavailable;
    };
    let result = admit(&claimed.text);
    let stopping = result.as_ref().is_ok_and(|receipt| !receipt.committed) && stopping();
    finish_steer_queued(queue, &claimed, result, stopping)
}

/// `SteerDraftOutcome`.
#[derive(Debug, Clone, PartialEq)]
pub enum SteerDraftOutcome<E> {
    /// Pi accepted the guidance.
    Admitted,
    /// Saved as conversation history, but the run ended first.
    Committed(Option<RunInputRejectionReason>),
    /// The run ended and nothing was saved, so the message joined the queue.
    Queued {
        /// The queue is paused and waits for Resume.
        paused: bool,
    },
    /// Nothing was written or queued; the draft stays in the composer.
    Rejected(Option<RunInputRejectionReason>),
    /// The outcome is unknown; the draft stays.
    Unknown(E),
}

fn queue_late<E>(queue: &mut ChatMessageQueue, message: QueuedChatMessage) -> Result<SteerDraftOutcome<E>, QueueError> {
    queue.add(message)?;
    Ok(SteerDraftOutcome::Queued { paused: queue.snapshot().paused })
}

/// `steerDraftOrQueue`: steer a text-only draft into the current run, queuing it when the run
/// already ended. A run the person is stopping never auto-sends, and a committed receipt is
/// never queued. `Err` is a queue validation failure for the fallback.
pub fn steer_draft_or_queue<E>(
    queue: &mut ChatMessageQueue,
    message: QueuedChatMessage,
    stream_id: Option<&str>,
    stopping: impl Fn() -> bool,
    admit: impl FnOnce(&str, &str) -> Result<RunInputAdmission, E>,
) -> Result<SteerDraftOutcome<E>, QueueError> {
    if stopping() {
        return Ok(SteerDraftOutcome::Rejected(Some(RunInputRejectionReason::Cancelled)));
    }
    let Some(stream_id) = stream_id else {
        return queue_late(queue, message);
    };
    let receipt = match admit(stream_id, &message.text) {
        Ok(receipt) => receipt,
        Err(error) => return Ok(SteerDraftOutcome::Unknown(error)),
    };
    if receipt.committed {
        return Ok(if receipt.admitted {
            SteerDraftOutcome::Admitted
        } else {
            SteerDraftOutcome::Committed(receipt.reason)
        });
    }
    if receipt.unsaved_run_not_active() && !stopping() {
        return queue_late(queue, message);
    }
    Ok(SteerDraftOutcome::Rejected(if stopping() { Some(RunInputRejectionReason::Cancelled) } else { receipt.reason }))
}

/// Run input main already committed, to show in the open chat at once.
#[derive(Debug, Clone, PartialEq)]
pub struct CommittedRunInput {
    /// The committed message id.
    pub message_id: String,
    /// Its text.
    pub text: String,
    /// Epoch milliseconds.
    pub created_at: f64,
    /// `"voice"` for Aiden Live input.
    pub input_source: Option<String>,
}

/// `withCommittedRunInput`: append committed run input to the open chat's messages, keyed by
/// the committed id so a later reload never duplicates it. Returns `None` when it is already
/// shown.
pub fn with_committed_run_input(messages: &[ChatMessage], committed: &CommittedRunInput) -> Option<Vec<ChatMessage>> {
    if messages.iter().any(|message| message.id == committed.message_id) {
        return None;
    }
    let mut extra = Extra::new();
    if let Some(source) = &committed.input_source {
        extra.insert("inputSource".to_owned(), Value::from(source.as_str()));
    }
    let mut next = messages.to_vec();
    next.push(ChatMessage {
        id: committed.message_id.clone(),
        role: ChatRole::User,
        content: JsString::from(committed.text.as_str()),
        created_at: committed.created_at,
        model: None,
        reasoning: None,
        provider_failure: None,
        attachments: None,
        skill: None,
        hook_blocked: None,
        timeline: None,
        turn_stats: None,
        extra,
    });
    Some(next)
}
