//! The desktop's chat message queue (`renderer/lib/chat-message-queue.ts`): unsent follow-ups
//! behind a running reply, the queue editor, the compaction hold, and Steer admission.
//!
//! The queue state machine itself is [`aiden_composer_core::queue`]; this module is the host side.
//! It keeps one queue per chat, drives delivery when a reply settles, and turns the runtime's
//! run-input receipt ([`App::run_input`]) into the composer's [`SteerDraftOutcome`] /
//! [`SteerQueuedOutcome`] (the same receipts Electron's main process returns).
//!
//! Delivery timing: `poll` calls [`tick`] every frame. A queue delivers its first row only when
//! its chat has no live reply, the queue is not paused, held for compaction or being edited, and
//! the app has a background service to start the turn. This mirrors the TS pane's
//! `deliverQueuedMessage` after `waitUntilIdle`, with the chat's own reply as the idle gate.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use aiden_chat_orchestration::{ChatRunInputAdmissionResult, RunInputRejectionReason as AdmissionRejection};
use aiden_composer_core::attach::ImageAttachRegistry;
use aiden_composer_core::draft_store::DraftDelivery;
use aiden_composer_core::queue::{
    self, ChatMessageQueues, CompactionHoldOutcome, QueueError, QueuedChatMessage, RunInputRejectionReason,
    SettleOutcome, SteerDraftOutcome, can_steer_queued_message, committed_run_input_notice, late_steer_queued_notice,
    steer_rejection_message,
};
use aiden_feature_composer::ComposerHost as _;
use aiden_generation_core::contracts::RunInputMode;
use aiden_kernel::AppFeedback;
use aiden_protocol::Attachment;
use aiden_shell_core::route::Route;
use aiden_slash::catalog::{SkillInvocationV1, parse_skill_invocation_v1};
use aiden_slash::core::SelectedSkillInvocation;

use crate::app::App;

/// Why a waiting message with pictures stays when the chat's model can't see
/// (`renderer/main/chat-pane.tsx:3572`).
const QUEUED_IMAGES_NEED_VISION: &str = "Switch to a vision-capable model before resuming these queued images.";

/// The desktop's queues and their host-side state.
#[derive(Default)]
pub struct QueueState {
    queues: ChatMessageQueues,
    /// Draft deliveries that arrived while a send was in flight, applied when it settles
    /// (`stageComposerText` lands in the store instead of being dropped).
    deferred_drafts: Vec<DraftDelivery>,
    /// The screenshot-to-chat receivers (`ComposerImageAttachRegistry`).
    pub image_receivers: ImageAttachRegistry,
    /// Chats that had a live reply at the previous tick, to notice a run that ended in an error.
    observed_live: BTreeSet<String>,
    /// Every chat that has a queue (the registry itself keeps its queues private).
    known: BTreeSet<String>,
    /// Chats whose automatic delivery is paused, mirrored for immutable reads (the view's
    /// `queue_paused`).
    paused_chats: BTreeSet<String>,
    /// The open chat whose composer is mounted.
    open_chat: String,
    /// The chat whose queued-message editor is open.
    editing: Option<String>,
    /// Steers waiting out a run's start (`admitRunInputOnceStarted`), retried from
    /// [`tick_steer`] so the UI thread never sleeps.
    pending_steers: Vec<PendingSteer>,
    /// How many admissions were asked for, to number them.
    asked: u64,
    /// Decoded composer/queued-row image thumbnails keyed by attachment id.
    attachment_thumbnails: Mutex<HashMap<String, Option<rune::Image>>>,
    /// Test seam: scripted answers that stand in for main's `chat:admitRunInput` (the Electron
    /// e2e spec replaces that IPC handler). Consumed front first; empty means the real admission.
    pub admission_faults: VecDeque<AdmissionFault>,
    /// Test seam: the answer once [`QueueState::admission_faults`] is used up (`None`: real).
    pub admission_fault_fallback: Option<AdmissionFault>,
}

impl std::fmt::Debug for QueueState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueueState")
            .field("known", &self.known)
            .field("paused_chats", &self.paused_chats)
            .field("open_chat", &self.open_chat)
            .field("pending_steers", &self.pending_steers)
            .finish_non_exhaustive()
    }
}

/// One scripted run-input admission answer (test seam, see [`QueueState::admission_faults`]).
#[derive(Debug, Clone)]
pub enum AdmissionFault {
    /// Main refuses without reaching the run: nothing is saved (`{admitted:false, reason}`).
    Refuse(AdmissionRejection),
    /// Main admits and saves the input, then its acknowledgment is lost (the IPC throws).
    LoseAcknowledgment,
}

/// Where a pending Steer came from.
#[derive(Debug, Clone)]
struct PendingSteer {
    chat_id: String,
    text: String,
    /// `None`: the composer draft; `Some(id)`: a claimed queued row.
    row_id: Option<String>,
    attempt: usize,
    due_ms: i64,
    /// The admission this one waits for, while the person's hooks look at the text.
    asked: Option<u64>,
    /// How that admission ended.
    answer: Option<Receipt>,
}

type Receipt = Result<ChatRunInputAdmissionResult, aiden_chat_orchestration::RunInputAdmissionError>;

/// How long a steer waits for its receipt at once. Only the person's hooks take longer.
const RECEIPT_GRACE: std::time::Duration = std::time::Duration::from_millis(100);

/// One admission that was asked for.
enum Asked {
    Answered(Receipt),
    /// [`PendingSteer::answer`] gets it.
    Later(u64),
}

impl QueueState {
    /// The rows shown for `chat_id`, without creating a queue for an idle chat.
    pub fn rows(&mut self, chat_id: &str) -> Vec<QueuedChatMessage> {
        if self.queues.contains(chat_id) { self.queues.queue(chat_id).snapshot().messages.clone() } else { Vec::new() }
    }

    /// Whether `chat_id` has a queue: a chat that was deleted or forgotten has none.
    pub(crate) fn holds(&self, chat_id: &str) -> bool {
        self.known.contains(chat_id)
    }

    /// Whether automatic delivery is paused for `chat_id`.
    pub fn paused(&self, chat_id: &str) -> bool {
        self.paused_chats.contains(chat_id)
    }

    /// Re-reads the core queue's pause flag into the mirror after a mutation.
    fn refresh_paused(&mut self, chat_id: &str) {
        let paused = self.queues.contains(chat_id) && self.queues.queue(chat_id).snapshot().paused;
        if paused {
            self.paused_chats.insert(chat_id.to_owned());
        } else {
            self.paused_chats.remove(chat_id);
        }
    }

    pub(crate) fn queue(&mut self, chat_id: &str) -> &mut queue::ChatMessageQueue {
        self.known.insert(chat_id.to_owned());
        self.queues.queue(chat_id)
    }
}

/// Steers a composer draft (`steerDraftOrQueue`): `None` while the receipt is pending (the run
/// is still starting; [`tick_steer`] settles the composer later), `Some` when it settles now.
pub fn begin_steer_draft(app: &mut App, chat_id: &str, text: &str) -> Option<Result<(), String>> {
    if text.encode_utf16().count() > queue::MAX_RUN_INPUT_TEXT {
        return Some(Err("Guidance is too long to steer. Queue it as a follow-up instead.".to_owned()));
    }
    if text.trim().is_empty() {
        return Some(Err(steer_rejection_message(Some(RunInputRejectionReason::Invalid)).to_owned()));
    }
    let live = app.turns.live.get(chat_id);
    if live.is_some_and(|l| l.stopping) {
        return Some(Err(steer_rejection_message(Some(RunInputRejectionReason::Cancelled)).to_owned()));
    }
    if live.is_none() {
        // `steerDraftOrQueue` with no stream: the message joins the queue as the next turn.
        return Some(queue_late(app, chat_id, text));
    }
    match admit_in_turn(app, chat_id, text, None)? {
        Ok(receipt) if waits_for_start(app, chat_id, &receipt) => {
            schedule_retry(app, chat_id, text, None, 0);
            None
        }
        Ok(receipt) => Some(settle_draft_receipt(app, chat_id, text, receipt)),
        Err(_) => Some(Err(unknown_guidance_message().to_owned())),
    }
}

/// A new steer's receipt, or none while [`tick_steer`] waits for it: behind the ones asked for before it.
fn admit_in_turn(app: &mut App, chat_id: &str, text: &str, row_id: Option<&str>) -> Option<Receipt> {
    let asked = if app.queue.pending_steers.iter().any(|p| p.chat_id == chat_id && p.asked.is_some()) {
        None
    } else {
        match admit_once(app, chat_id, text) {
            Asked::Answered(receipt) => return Some(receipt),
            Asked::Later(number) => Some(number),
        }
    };
    app.queue.pending_steers.push(PendingSteer {
        chat_id: chat_id.to_owned(),
        text: text.to_owned(),
        row_id: row_id.map(str::to_owned),
        attempt: 0,
        due_ms: app.env.clock.now_ms(),
        asked,
        answer: None,
    });
    None
}

/// Asks for one admission beside the window: a `UserPromptSubmit` hook may take minutes.
fn admit_apart(app: &mut App, chat_id: &str, text: &str) -> Asked {
    let request = app.run_input_request(chat_id, text, RunInputMode::Steer, false);
    let Some((request, background)) = request.zip(app.services.background.as_ref()) else {
        return Asked::Answered(Ok(ChatRunInputAdmissionResult::refused(
            AdmissionRejection::RunNotActive,
            false,
            None,
        )));
    };
    let (service, window) = (background.service.clone(), crate::app_proposals::Window::new(app.services.ui.clone()));
    let (answer, at_once) = std::sync::mpsc::sync_channel(1);
    // Whether the window still waits; whoever holds it decides which way the receipt goes.
    let waits = std::sync::Arc::new(Mutex::new(true));
    let still_waits = std::sync::Arc::clone(&waits);
    let (number, chat) = (app.queue.asked + 1, chat_id.to_owned());
    app.queue.asked = number;
    background.runtime.spawn(async move {
        let receipt = service.admit_run_input(request).await;
        if *still_waits.lock().unwrap_or_else(PoisonError::into_inner) {
            drop(answer.send(receipt));
        } else {
            window.post(move |app| {
                if let Ok(receipt) = &receipt {
                    app.run_input_ended(&chat, receipt);
                }
                if let Some(steer) = app.queue.pending_steers.iter_mut().find(|p| p.asked == Some(number)) {
                    steer.answer = Some(receipt);
                }
            });
        }
    });
    let receipt = at_once.recv_timeout(RECEIPT_GRACE).or_else(|_| {
        let mut waits = waits.lock().unwrap_or_else(PoisonError::into_inner);
        *waits = false;
        at_once.try_recv()
    });
    let Ok(receipt) = receipt else { return Asked::Later(number) };
    if let Ok(receipt) = &receipt {
        app.run_input_ended(chat_id, receipt);
    }
    Asked::Answered(receipt)
}

/// `queueLate`: nothing was written, so the text joins the queue as the next turn.
fn queue_late(app: &mut App, chat_id: &str, text: &str) -> Result<(), String> {
    let row = QueuedChatMessage::text(app.env.ids.uuid(), text);
    queue_row(app, chat_id, row).map_err(|error| error.to_string())?;
    app.toast(late_steer_queued_notice(app.queue.paused(chat_id)), None);
    Ok(())
}

/// The composer draft's [`SteerDraftOutcome`] from main's receipt, with the TS notices.
fn settle_draft_receipt(
    app: &mut App,
    chat_id: &str,
    text: &str,
    receipt: ChatRunInputAdmissionResult,
) -> Result<(), String> {
    if receipt.committed {
        if receipt.admitted {
            app.toast("Guidance sent. Aiden will read it at the next step.", None);
            return Ok(());
        }
        app.toast(committed_run_input_notice(map_reason(receipt.reason)), None);
        return Ok(());
    }
    if app.turns.live.get(chat_id).is_some_and(|live| live.stopping) {
        return Err(steer_rejection_message(Some(RunInputRejectionReason::Cancelled)).to_owned());
    }
    match receipt.reason {
        Some(AdmissionRejection::RunNotActive) => queue_late(app, chat_id, text),
        reason => Err(steer_rejection_message(map_reason(reason)).to_owned()),
    }
}

/// One run-input admission (`chat:admitRunInput`), through the test seam when it is scripted.
fn admit_once(app: &mut App, chat_id: &str, text: &str) -> Asked {
    let fault = app.queue.admission_faults.pop_front().or_else(|| app.queue.admission_fault_fallback.clone());
    match fault {
        None => admit_apart(app, chat_id, text),
        Some(AdmissionFault::Refuse(reason)) => {
            Asked::Answered(Ok(ChatRunInputAdmissionResult::refused(reason, false, None)))
        }
        Some(AdmissionFault::LoseAcknowledgment) => {
            Asked::Answered(app.run_input(chat_id, text, RunInputMode::Steer).and_then(|receipt| {
                if waits_for_start(app, chat_id, &receipt) {
                    // Wait out the run's start before losing the acknowledgment of the real admission.
                    app.queue.admission_faults.push_front(AdmissionFault::LoseAcknowledgment);
                    return Ok(receipt);
                }
                Err(aiden_chat_orchestration::RunInputAdmissionError::UnknownOutcome)
            }))
        }
    }
}

/// `admitRunInputOnceStarted`: a send is steerable before the service has handled its
/// `StartTurn`, and main answers `run_not_active` until then. That answer saves nothing, so it
/// is retried while this window's run is still live (`RUN_INPUT_START_RETRY_MS`).
fn waits_for_start(app: &App, chat_id: &str, receipt: &ChatRunInputAdmissionResult) -> bool {
    !receipt.admitted
        && !receipt.committed
        && receipt.reason == Some(AdmissionRejection::RunNotActive)
        && app.turns.live.get(chat_id).is_some_and(|live| !live.stopping)
}

fn schedule_retry(app: &mut App, chat_id: &str, text: &str, row_id: Option<String>, attempt: usize) -> u64 {
    let wait = queue::RUN_INPUT_START_RETRY_MS.get(attempt).copied().unwrap_or(0);
    app.queue.pending_steers.push(PendingSteer {
        chat_id: chat_id.to_owned(),
        text: text.to_owned(),
        row_id,
        attempt,
        due_ms: app.env.clock.now_ms().saturating_add(i64::try_from(wait).unwrap_or(i64::MAX)),
        asked: None,
        answer: None,
    });
    app.services.wake.wake();
    wait
}

/// Retries Steers that are waiting out a run's start, and settles them (composer draft or
/// queued row) once main answers for good or the run ends. Returns whether anything changed.
pub fn tick_steer(app: &mut App, tx: &mut rune::Tx) -> bool {
    super::take_back::tick(app, tx);
    if app.queue.pending_steers.is_empty() {
        return false;
    }
    let pending_list = std::mem::take(&mut app.queue.pending_steers);
    let mut changed = false;
    for mut pending in pending_list {
        // One text at a time reaches a run, in the order they were steered.
        let behind = |p: &PendingSteer| p.chat_id == pending.chat_id && p.asked.is_some();
        if (pending.asked.is_some() && pending.answer.is_none())
            || (pending.asked.is_none() && app.queue.pending_steers.iter().any(behind))
        {
            app.queue.pending_steers.push(pending);
            continue;
        }
        let stopping = app.turns.live.get(&pending.chat_id).is_some_and(|live| live.stopping);
        let live = app.turns.live.get(&pending.chat_id).is_some_and(|live| !live.stopping);
        let now = app.env.clock.now_ms();
        if live && pending.answer.is_none() && now < pending.due_ms {
            let wait = u64::try_from(pending.due_ms - now).unwrap_or(0).max(1);
            app.queue.pending_steers.push(pending);
            tx.wake_after(std::time::Duration::from_millis(wait));
            continue;
        }
        let result = if let Some(answer) = pending.answer.take() {
            answer
        } else if live {
            match admit_once(app, &pending.chat_id, &pending.text) {
                Asked::Answered(receipt) => receipt,
                Asked::Later(number) => {
                    app.queue.pending_steers.push(PendingSteer { asked: Some(number), ..pending });
                    continue;
                }
            }
        } else if stopping {
            Ok(ChatRunInputAdmissionResult::refused(AdmissionRejection::Cancelled, false, None))
        } else {
            // The run ended while waiting: main would answer `run_not_active` and save nothing.
            Ok(ChatRunInputAdmissionResult::refused(AdmissionRejection::RunNotActive, false, None))
        };
        let next = pending.attempt + 1;
        if let Ok(receipt) = &result
            && waits_for_start(app, &pending.chat_id, receipt)
            && next < queue::RUN_INPUT_START_RETRY_MS.len()
        {
            let wait = schedule_retry(app, &pending.chat_id, &pending.text, pending.row_id, next);
            tx.wake_after(std::time::Duration::from_millis(wait.max(1)));
            continue;
        }
        match pending.row_id {
            Some(row_id) => settle_queued_receipt(app, &pending.chat_id, &row_id, result),
            None => {
                let outcome = match result {
                    Ok(receipt) => settle_draft_receipt(app, &pending.chat_id, &pending.text, receipt),
                    Err(_) => Err(unknown_guidance_message().to_owned()),
                };
                // The composer still holds the in-flight send only when it is this chat's.
                if app.composer.sending && app.composer_chat_id() == pending.chat_id {
                    let outcome: SteerDraftOutcome<String> = match outcome {
                        Ok(()) => SteerDraftOutcome::Admitted,
                        Err(message) => SteerDraftOutcome::Unknown(message),
                    };
                    aiden_feature_composer::settle_steer_outcome(app, outcome, tx);
                } else {
                    app.settle_detached_send(&pending.chat_id, outcome.is_err());
                    if let Err(message) = outcome {
                        app.toast(&message, None);
                    }
                }
            }
        }
        changed = true;
    }
    if changed {
        app.sync();
        // A late Steer may have queued a row after `queue::tick` already ran this frame; wake
        // the next poll so it delivers immediately.
        app.services.wake.wake();
    }
    changed
}

fn map_reason(reason: Option<AdmissionRejection>) -> Option<RunInputRejectionReason> {
    match reason {
        Some(AdmissionRejection::RunNotActive) => Some(RunInputRejectionReason::RunNotActive),
        Some(AdmissionRejection::Cancelled) => Some(RunInputRejectionReason::Cancelled),
        Some(AdmissionRejection::Capacity) => Some(RunInputRejectionReason::Capacity),
        Some(AdmissionRejection::Invalid) => Some(RunInputRejectionReason::Invalid),
        None => None,
    }
}

fn unknown_guidance_message() -> &'static str {
    "Aiden couldn't confirm the guidance. Check the conversation before sending it again."
}

/// Adds a row to `chat_id`'s queue (`queue.add`).
pub fn queue_row(app: &mut App, chat_id: &str, row: QueuedChatMessage) -> Result<(), QueueError> {
    app.queue.queue(chat_id).add(row)?;
    app.sync();
    Ok(())
}

/// Deletes a queued row (`queue.remove`).
pub fn remove(app: &mut App, id: &str) {
    let chat_id = crate::remote_chat::queue::composer_queue_id(app);
    app.queue.queue(&chat_id).remove(id);
    if app.composer.queued_editing_id.as_deref() == Some(id) {
        app.composer.queued_editing_id = None;
    }
    app.sync();
}

/// Opens the queued-message editor (`queue.edit`): `false` refuses while a row is sending.
pub fn begin_edit(app: &mut App, chat_id: &str, id: &str) -> bool {
    let open = app.queue.queue(chat_id).edit(id);
    if open {
        app.queue.editing = Some(chat_id.to_owned());
    }
    open
}

/// Closes the editor without saving (`queue.closeEditor`).
pub fn end_edit(app: &mut App, chat_id: &str) {
    app.queue.queue(chat_id).close_editor();
    app.queue.editing = None;
}

/// Closes the editor when its chat is left (queued-messages.tsx:40), or its queue would wait for a
/// save that can no longer happen.
pub fn follow_route(app: &mut App) {
    let shown = crate::remote_chat::active(app) || matches!(app.route(), Route::Home | Route::Chat { .. });
    let shown = shown.then(|| crate::remote_chat::queue::composer_queue_id(app));
    let Some(left) = app.queue.editing.clone().filter(|chat| shown.as_ref() != Some(chat)) else { return };
    end_edit(app, &left);
    app.composer.queued_editing_id = None;
    app.composer.queued_edit_focused = false;
}

/// Replaces a queued row's text (`queue.update`).
pub fn update(app: &mut App, chat_id: &str, id: &str, text: &str) -> Result<(), String> {
    let existing = app
        .queue
        .queue(chat_id)
        .snapshot()
        .messages
        .iter()
        .find(|m| m.id == id)
        .cloned()
        .ok_or_else(|| "This queued message is no longer waiting.".to_owned())?;
    let next = QueuedChatMessage { text: text.to_owned(), ..existing };
    app.queue.queue(chat_id).update(next).map_err(|error| error.to_string())?;
    app.sync();
    Ok(())
}

/// Reorders a queued row by `delta` (`queue.move` through the keyboard path).
pub fn reorder(app: &mut App, chat_id: &str, id: &str, delta: isize) {
    let queue = app.queue.queue(chat_id);
    let messages = &queue.snapshot().messages;
    let Some(from) = messages.iter().position(|m| m.id == id) else { return };
    let to = from.saturating_add_signed(delta);
    if to >= messages.len() {
        return;
    }
    queue.move_to(id, to);
    app.sync();
}

/// The number of rows waiting for `chat_id`.
pub fn queued_count(app: &mut App, chat_id: &str) -> usize {
    app.queue.rows(chat_id).len()
}

/// Whether `chat_id`'s automatic delivery is paused (`queue.getSnapshot().paused`).
pub fn paused(app: &mut App, chat_id: &str) -> bool {
    app.queue.paused(chat_id)
}

/// Pauses automatic delivery (`queue.pause`).
pub fn pause(app: &mut App, chat_id: &str) {
    app.queue.queue(chat_id).pause();
    app.queue.refresh_paused(chat_id);
    app.sync();
}

/// Resumes automatic delivery (`queue.resume`).
pub fn resume(app: &mut App, chat_id: &str) {
    app.queue.queue(chat_id).resume();
    app.queue.refresh_paused(chat_id);
    app.sync();
}

/// A new reply resumes a queue that holds nothing (`handleSend` in `chat-pane.tsx`): Stop pauses it
/// even then, and what is queued next would wait for a Resume nobody offered.
pub(crate) fn resume_empty(app: &mut App, chat_id: &str) {
    if queued_count(app, chat_id) == 0 && paused(app, chat_id) {
        resume(app, chat_id);
    }
}

/// Stop pauses this chat's queued follow-ups instead of erasing them (`onStop` in
/// `chat-pane.tsx`): the person can resume or delete them.
pub fn pause_for_stop(app: &mut App, chat_id: &str) {
    app.queue.queue(chat_id).pause();
    app.queue.refresh_paused(chat_id);
}

/// Holds queued delivery while a manual compaction runs (`queue.holdForCompaction`).
pub fn hold_for_compaction(app: &mut App, chat_id: &str) {
    app.queue.queue(chat_id).hold_for_compaction();
}

/// Releases the compaction hold; a failed compaction pauses the queue (`releaseCompactionHold`).
/// Returns whether queued rows were paused.
pub fn release_compaction_hold(app: &mut App, chat_id: &str, outcome: Option<&CompactionHoldOutcome>) -> bool {
    let paused = app.queue.queue(chat_id).release_compaction_hold(outcome);
    app.queue.refresh_paused(chat_id);
    app.sync();
    paused
}

/// A reply settled: a failed or cancelled run pauses the queue (TS `onError` / `onStop`).
/// A successful run leaves delivery to [`tick`], which sends the next row in order.
pub fn turn_finished(app: &mut App, chat_id: &str, failed: bool, cancelled: bool) {
    if failed || cancelled {
        pause(app, chat_id);
    }
}

/// Whether the chat's running reply can take guidance now (the view's `steer_available`).
pub fn steer_available(app: &App, chat_id: &str) -> bool {
    app.turns.live.get(chat_id).is_some_and(|live| !live.stopping)
}

/// Delivers the next queued row when its chat is idle. Returns whether anything changed.
pub fn tick(app: &mut App) -> bool {
    let mut changed = false;
    // A run that ended in an error pauses its queue, even when the error event came in through
    // a path that did not call `turn_finished` (a start failure, for instance).
    let live: BTreeSet<String> = app.turns.live.keys().cloned().collect();
    let observed: Vec<String> = app.queue.observed_live.iter().cloned().collect();
    for chat_id in observed {
        if !live.contains(&chat_id) && app.turns.turn_errors.contains_key(&chat_id) {
            let queue = app.queue.queue(&chat_id);
            if !queue.snapshot().paused {
                queue.pause();
                app.queue.refresh_paused(&chat_id);
                changed = true;
            }
        }
    }
    for chat_id in live.iter() {
        let paused = app.queue.queues.contains(chat_id) && app.queue.queue(chat_id).snapshot().paused;
        if paused {
            app.queue.paused_chats.insert(chat_id.clone());
        } else {
            app.queue.paused_chats.remove(chat_id);
        }
    }
    app.queue.observed_live = live.clone();
    if app.services.background.is_some() {
        // `deliverQueuedMessage`'s `isCurrent`: only the open chat delivers its queue ("Open this
        // chat to continue its queue."), and only once the chat's admission lease and background
        // generation have both settled (`open_chat_busy`).
        let chat_id = app.composer_chat_id();
        if app.queue.known.contains(&chat_id)
            && !app.open_chat_busy()
            && let Some(row) = app.queue.queue(&chat_id).claim()
        {
            // The turn never sees the message: what is set for the next turn below must not be left over.
            if crate::browser_grab::text_only_model(app) && aiden_feature_composer::grab::shows_image(&row.attachments)
            {
                app.turns.turn_errors.insert(chat_id.clone(), QUEUED_IMAGES_NEED_VISION.to_owned());
                settle(app, &chat_id, &row.id, SettleOutcome::Failed);
                return true;
            }
            // NOTE O-browser5a: a queued message keeps its grabbed browser elements.
            app.turns.next_grabbed_elements = row.grabbed_elements.clone().unwrap_or_default();
            app.turns.next_input_source = row.options.as_ref().and_then(|o| o.input_source.clone());
            app.turns.next_visualize = row.options.as_ref().and_then(|o| o.visualize) == Some(true);
            let sent = queued_skill(&row).and_then(|skill| {
                let skill = skill.map(|invocation| SelectedSkillInvocation {
                    workspace_id: app.skill_workspace_id().unwrap_or_default(),
                    invocation,
                });
                app.start_turn_with_skill(&chat_id, &row.text, row.attachments.clone(), skill.clone()).map(|()| skill)
            });
            match sent {
                Ok(skill) => {
                    app.queue.queue(&chat_id).settle(&row.id, SettleOutcome::Sent);
                    if app.transcript.chat_id == chat_id {
                        app.reload_transcript();
                    }
                    app.record_submitted_prompt(&chat_id, skill);
                }
                Err(error) => {
                    app.turns.next_visualize = false; // a missing skill refuses the send before the turn takes it
                    app.queue.queue(&chat_id).settle(&row.id, SettleOutcome::Failed);
                    app.turns.turn_errors.entry(chat_id.clone()).or_insert(error);
                }
            }
            app.queue.refresh_paused(&chat_id);
            changed = true;
        }
    }
    if changed {
        app.sync();
    }
    // Deliveries that arrived while a send was in flight are shown now, never dropped.
    if !app.composer.sending && !app.queue.deferred_drafts.is_empty() {
        flush_deferred_drafts(app);
        changed = true;
    }
    changed
}

/// The skill a queued message was written with. It is looked up again when the message goes out, so
/// one that is gone by then refuses the send and the message stays queued.
pub fn queued_skill(row: &QueuedChatMessage) -> Result<Option<SkillInvocationV1>, String> {
    row.skill_invocation.as_ref().map(parse_skill_invocation_v1).transpose().map_err(|error| error.message)
}

/// Drops all queue state for a deleted chat so a pending tick or retry never recreates it.
pub fn forget_chat(app: &mut App, chat_id: &str) {
    app.queue.queues.discard(chat_id);
    app.queue.known.remove(chat_id);
    app.queue.paused_chats.remove(chat_id);
    app.queue.observed_live.remove(chat_id);
    app.queue.pending_steers.retain(|p| p.chat_id != chat_id);
}

/// [`forget_chat`] for every chat whose key starts with `prefix` (a forgotten computer's chats).
pub fn forget_chats_starting(app: &mut App, prefix: &str) {
    let gone: Vec<String> = app.queue.known.iter().filter(|key| key.starts_with(prefix)).cloned().collect();
    for key in gone {
        forget_chat(app, &key);
    }
}

/// Drops a chat's queue once nothing watches it and it holds nothing (`unobserved`): no rows, no
/// pause, nothing in flight.
pub fn release_if_idle(app: &mut App, chat_id: &str) {
    if app.queue.queues.contains(chat_id) && app.queue.queue(chat_id).snapshot().holds_nothing() {
        forget_chat(app, chat_id);
    }
}

/// Claims the next row to send (`queue.claim`), for a chat that another computer runs.
pub fn claim(app: &mut App, chat_id: &str) -> Option<QueuedChatMessage> {
    app.queue.queue(chat_id).claim()
}

/// Settles a claimed row (`queue.settle`): a failed send keeps it and pauses the queue.
pub fn settle(app: &mut App, chat_id: &str, id: &str, outcome: SettleOutcome) {
    app.queue.queue(chat_id).settle(id, outcome);
    changed(app, chat_id);
}

/// Shows a queue that was changed directly.
pub fn changed(app: &mut App, chat_id: &str) {
    app.queue.refresh_paused(chat_id);
    app.sync();
}

/// Settles a claimed queued row after main's run-input admission finishes.
fn settle_queued_receipt(
    app: &mut App,
    chat_id: &str,
    row_id: &str,
    result: Result<ChatRunInputAdmissionResult, aiden_chat_orchestration::RunInputAdmissionError>,
) {
    match result {
        Ok(receipt) if receipt.committed => {
            app.queue.queue(chat_id).settle(row_id, SettleOutcome::Sent);
            app.queue.refresh_paused(chat_id);
            if receipt.admitted {
                app.toast("Guidance sent. Aiden will read it at the next step.", None);
            } else {
                app.toast(committed_run_input_notice(map_reason(receipt.reason)), None);
            }
        }
        Ok(receipt) => {
            app.queue.queue(chat_id).settle(row_id, SettleOutcome::Deferred);
            app.queue.refresh_paused(chat_id);
            let stopping = app.turns.live.get(chat_id).is_some_and(|l| l.stopping);
            if !stopping && receipt.reason == Some(AdmissionRejection::RunNotActive) {
                app.toast(late_steer_queued_notice(app.queue.paused(chat_id)), None);
            } else {
                let reason =
                    if stopping { Some(RunInputRejectionReason::Cancelled) } else { map_reason(receipt.reason) };
                app.toast(&format!("{} The message stays queued.", steer_rejection_message(reason)), None);
            }
        }
        Err(_) => {
            app.queue.queue(chat_id).settle(row_id, SettleOutcome::Failed);
            app.queue.refresh_paused(chat_id);
            app.toast(
                "Aiden couldn't confirm the guidance. The queue is paused; check the conversation before resuming.",
                None,
            );
        }
    }
}

/// `steerQueuedMessage` against main's run-input admission: a committed receipt removes the row,
/// a rejection keeps it queued for the normal follow-up path, and an unknown outcome pauses the
/// queue so it is never auto-sent as a possible duplicate turn.
pub fn begin_steer_queued(app: &mut App, id: &str) {
    let chat_id = app.composer_chat_id();
    let Some(row) = app.queue.queue(&chat_id).claim_by_id(id) else { return };
    if !can_steer_queued_message(&row) {
        app.queue.queue(&chat_id).settle(&row.id, SettleOutcome::Deferred);
        app.queue.refresh_paused(&chat_id);
        return;
    }
    let stopping = app.turns.live.get(&chat_id).is_some_and(|l| l.stopping);
    if stopping {
        app.queue.queue(&chat_id).settle(&row.id, SettleOutcome::Deferred);
        app.queue.refresh_paused(&chat_id);
        app.toast(
            &format!("{} The message stays queued.", steer_rejection_message(Some(RunInputRejectionReason::Cancelled))),
            None,
        );
        return;
    }
    if !app.turns.live.contains_key(&chat_id) {
        // The row is already queued; it sends as the next turn once the run settles.
        app.queue.queue(&chat_id).settle(&row.id, SettleOutcome::Deferred);
        app.queue.refresh_paused(&chat_id);
        app.toast(late_steer_queued_notice(app.queue.paused(&chat_id)), None);
        return;
    }
    let Some(result) = admit_in_turn(app, &chat_id, &row.text, Some(&row.id)) else {
        app.sync();
        return;
    };
    if let Ok(receipt) = &result
        && waits_for_start(app, &chat_id, receipt)
    {
        schedule_retry(app, &chat_id, &row.text, Some(row.id), 0);
        app.sync();
        return;
    }
    settle_queued_receipt(app, &chat_id, &row.id, result);
    app.sync();
}

/// `deliver_draft` for the desktop: a delivery that arrives while a send is in flight waits in
/// [`QueueState::deferred_drafts`] instead of being dropped, and lands when the send settles.
pub fn deliver_draft(app: &mut App, delivery: DraftDelivery) {
    if app.composer.sending {
        app.queue.deferred_drafts.push(delivery);
        return;
    }
    aiden_feature_composer::deliver_draft(app, delivery);
    crate::composer::drafts::save_soon(app);
}

/// Applies deliveries that waited for the in-flight send to settle.
pub fn flush_deferred_drafts(app: &mut App) {
    if app.composer.sending || app.queue.deferred_drafts.is_empty() {
        return;
    }
    for delivery in std::mem::take(&mut app.queue.deferred_drafts) {
        aiden_feature_composer::deliver_draft(app, delivery);
    }
    crate::composer::drafts::save_soon(app);
}

/// Registers the open composer with the screenshot-to-chat registry (`ImageAttachRegistry`).
pub fn track_composer(app: &mut App, chat_id: &str) {
    if app.queue.open_chat == chat_id {
        return;
    }
    app.queue.open_chat = chat_id.to_owned();
    super::take_back::composer_moved(app);
    app.queue.image_receivers = ImageAttachRegistry::default();
    app.queue
        .image_receivers
        .register(aiden_composer_core::attach::ImageReceiver { chat_id: chat_id.to_owned(), available: true });
}

/// Hands a PNG to `chat_id`'s composer, which takes it like a pasted one. False when that composer
/// can't take one now.
pub fn deliver_image(app: &mut App, chat_id: &str, name: &str, png: &[u8]) -> bool {
    let registry = app.queue.image_receivers.clone();
    aiden_feature_composer::deliver_composer_images(app, &registry, chat_id, 1, |app| {
        app.read_image(png, Some(name));
    })
}

/// Decodes and caches an image attachment for staged chips, queued rows, and transcript images
/// (both inline base64 `data` and stored `aiden-attachment://` URLs).
pub fn attachment_thumbnail(app: &App, attachment: &Attachment) -> Option<rune::Image> {
    if attachment.kind != aiden_protocol::AttachmentKind::Image {
        return None;
    }
    if let Some(data) = attachment.data.as_deref() {
        return thumbnail(app, &attachment.id, data);
    }
    let mut cache = app.queue.attachment_thumbnails.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(cached) = cache.get(&attachment.id) {
        return cached.clone();
    }
    let decoded = crate::hosts::transcript::stored_attachment_image(
        &app.services.chats,
        &app.shell_cores.image_cache,
        attachment,
    );
    cache.insert(attachment.id.clone(), decoded.clone());
    decoded
}

/// The picture in `data` (base64), decoded once and kept under `key`.
pub(crate) fn thumbnail(app: &App, key: &str, data: &str) -> Option<rune::Image> {
    use base64::Engine as _;
    let mut cache = app.queue.attachment_thumbnails.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(cached) = cache.get(key) {
        return cached.clone();
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok();
    let decoded = bytes.map(|bytes| app.shell_cores.image_cache.load(bytes));
    cache.insert(key.to_owned(), decoded.clone());
    decoded
}
