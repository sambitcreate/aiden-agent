//! What a durable Bot on `aiden serve` is asked to do: take a message, go on with a turn that was cut
//! short, drop it, or stop. The conversations themselves run in `BotSessionService`, as in the desktop
//! app and the npm CLI (`packages/cli/src/bots.ts:890-930`).

use aiden_bot_runtime::bot_session_service::{
    BOTS_HELD_ELSEWHERE_MESSAGE, BotInputAttachment, BotReplyOutcome, BotSendInput, BotSessionErrorReason,
    BotSessionFailure, BotStopTarget, BotWithdrawResult, SEND_STOPPED,
};
use aiden_bot_runtime::durable_harness::{DurableConversation, SubmissionRecord};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::SessionSlot;
use tokio::time::sleep;

use super::super::*;
use super::host::STOPPING;
use super::snapshot::name_of;

/// How a turn that waits for the person refuses unattended messages.
const WAITS_FOR_RESUME: &str = "Bot turn was interrupted. Resume or dismiss before sending a new message.";
/// What whoever waits for an answer is told when it could not be saved. The turn waits for Resume.
const NOT_SAVED: &str = "The Bot's answer could not be saved. Resume to try again.";
/// Two Aidens run on one profile, and the other one has the Bots.
pub(super) const HELD_ELSEWHERE: &str =
    "Another Aiden on this computer has the Bots of this profile open. Quit it, then try again.";
/// A turn is between two states for less than this.
const SETTLING: Duration = Duration::from_millis(50);
/// How long whoever waits for an answer goes without looking again.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

/// Why a Bot takes no message (`BotSessionError`).
#[derive(Debug, Clone)]
pub(crate) struct BotSendError {
    /// main's reason code, when there is one.
    pub(crate) reason: Option<&'static str>,
    pub(crate) message: String,
}

impl BotSendError {
    fn because(reason: BotSessionErrorReason, message: impl Into<String>) -> Self {
        Self { reason: Some(reason.as_str()), message: message.into() }
    }

    /// The Bot's model, or what the Bot may use, is not there (`bot-session-service.ts:1406-1414`).
    fn model(message: String) -> Self {
        Self::because(BotSessionErrorReason::ModelError, message)
    }
}

/// An error of this server's files, which main gives no reason either.
impl From<String> for BotSendError {
    fn from(message: String) -> Self {
        match message == BOTS_HELD_ELSEWHERE_MESSAGE {
            true => Self::because(BotSessionErrorReason::Unavailable, HELD_ELSEWHERE),
            false => Self { reason: None, message },
        }
    }
}

impl From<BotSendError> for String {
    fn from(error: BotSendError) -> Self {
        error.message
    }
}

/// A message the Bot has.
pub(crate) struct Accepted {
    /// Its id in the Bot's conversation.
    pub(crate) submission_id: String,
    /// It was sent before.
    pub(crate) deduped: bool,
}

/// Where a message stands once nothing moves on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TurnEnd {
    Completed {
        reply: String,
    },
    Failed {
        error: String,
        reason: Option<String>,
        detail: Option<String>,
    },
    /// Its turn was cut short and waits for Resume.
    Interrupted,
    /// It waits behind a turn that waits for the person, or for the Bot to be unpaused.
    Queued,
    /// It ended without an answer, or its Bot is gone.
    Dismissed,
}

fn paused_refusal(bot_id: &str) -> BotSendError {
    BotSendError::because(BotSessionErrorReason::PausedByPerson, format!("paused_by_person: Bot {bot_id} is paused."))
}

/// The Bot has not finished with this message.
fn is_open(record: &SubmissionRecord) -> bool {
    matches!(record.status.as_str(), "queued" | "placed")
}

/// The routine run a message belongs to.
fn run_id_of(request_id: Option<&str>) -> Option<&str> {
    request_id.filter(|id| id.starts_with("routine:"))
}

fn send_refusal(bot_id: &str, failure: BotSessionFailure) -> BotSendError {
    use BotSessionErrorReason as Reason;
    let message = match failure.reason {
        _ if failure.message == BOTS_HELD_ELSEWHERE_MESSAGE => HELD_ELSEWHERE.to_owned(),
        Some(Reason::BotBusy | Reason::ConversationBusy) => format!("Bot {bot_id} already has a running turn."),
        Some(Reason::BotPaused) => WAITS_FOR_RESUME.to_owned(),
        Some(Reason::PausedByPerson) => return paused_refusal(bot_id),
        _ => failure.message,
    };
    BotSendError { reason: failure.reason.map(Reason::as_str), message }
}

fn images_of(attachments: &[Value]) -> Vec<BotInputAttachment> {
    let images = attachments.iter().filter(|item| item["type"] == "image");
    images
        .filter_map(|image| {
            Some(BotInputAttachment {
                data: image["data"].as_str()?.to_owned(),
                mime_type: image["mimeType"].as_str().unwrap_or("image/png").to_owned(),
            })
        })
        .collect()
}

impl CliBots {
    /// Sends one message to a durable Bot and waits for its answer. The Bot answers the messages it
    /// already has first.
    pub async fn send_durable(
        self: &Arc<Self>,
        bot_id: &str,
        text: &str,
        request_id: Option<&str>,
        attachments: Option<Vec<Value>>,
    ) -> Result<Value, String> {
        let mut input = BotSendInput::new(text);
        // A message without an id counts as nobody's (`botRunStartedByOwner`); this one is the person's.
        input.request_id = Some(request_id.map_or_else(|| uuid::Uuid::new_v4().to_string(), ToOwned::to_owned));
        input.attachments = images_of(&attachments.unwrap_or_default());
        if run_id_of(request_id).is_some() {
            // Never the person's own words.
            input.routine_label = Some("Routine".to_owned());
        }
        self.send_and_wait(bot_id, input).await
    }

    /// Sends `input` and waits until its turn ends, or it can't go on until the person acts.
    async fn send_and_wait(self: &Arc<Self>, bot_id: &str, input: BotSendInput) -> Result<Value, String> {
        let request_id = input.request_id.clone();
        let sent = self.accept(bot_id, input).await?;
        self.answer(bot_id, &sent.submission_id, request_id.as_deref(), sent.deduped).await?
    }

    /// Waits until the message was answered. The inner error is why its turn failed.
    async fn answer(
        self: &Arc<Self>,
        bot_id: &str,
        submission_id: &str,
        request_id: Option<&str>,
        deduped: bool,
    ) -> Result<Result<Value, String>, String> {
        let (status, reply) = match self.settled(bot_id, submission_id).await? {
            TurnEnd::Completed { reply } => ("completed", Some(reply)),
            TurnEnd::Interrupted => ("interrupted", None),
            TurnEnd::Queued => ("queued", None),
            // The provider's own words, when there are any.
            TurnEnd::Failed { error, detail, .. } => return Ok(Err(detail.unwrap_or(error))),
            TurnEnd::Dismissed => ("dismissed", None),
        };
        let session = self.durable_session_snapshot(bot_id).await.unwrap_or(Value::Null);
        let mut answer = json!({
            "status": status,
            "kind": status,
            "deduped": deduped,
            "submissionId": request_id.unwrap_or(submission_id),
            "requestId": request_id,
            "session": session,
        });
        if let Some(reply) = reply {
            answer["reply"] = json!(reply);
        }
        Ok(Ok(answer))
    }

    /// Takes a message for `bot_id`. It is on disk when this returns, and the Bot answers it after the
    /// ones before it (`send` in `bot-session-service.ts:1360-1520`).
    pub(crate) async fn accept(
        self: &Arc<Self>,
        bot_id: &str,
        mut input: BotSendInput,
    ) -> Result<Accepted, BotSendError> {
        self.host.bind(self);
        self.durable_bot(bot_id)?;
        let slot = SessionSlot::main(bot_id);
        // One for the whole way: a Stop that comes while the access is read counts too.
        let stop = self.bot_service.sending_stop(&slot, input.stop.take());
        input.stop = Some(stop.clone());
        let request_id = input.request_id.clone();
        let mut sent_again = false;
        if let Some(request_id) = request_id.as_deref()
            && let Some(submission_id) = self
                .bot_service
                .try_submission_for_request(bot_id, request_id)
                .await
                .map_err(|failure| send_refusal(bot_id, failure))?
        {
            // A message whose turn failed may be sent again. A routine's fire runs once.
            sent_again = run_id_of(Some(request_id)).is_none()
                && matches!(self.ended(&slot, &submission_id).await, Some(TurnEnd::Failed { .. }));
            if !sent_again {
                // It may wait since its turn could not start.
                self.answer_queued(bot_id).await;
                return Ok(Accepted { submission_id, deduped: true });
            }
        }
        self.may_work(&slot, run_id_of(request_id.as_deref()), &stop).await?;
        if let (true, Some(request_id)) = (sent_again, request_id.as_deref()) {
            let conversation = self.open_conversation(bot_id).await?;
            let _ = conversation.release_failed_request(request_id).map_err(|error| error.to_string())?;
        }
        self.answer_queued(bot_id).await;
        let sent = self.bot_service.try_send(bot_id, input).await.map_err(|failure| send_refusal(bot_id, failure))?;
        Ok(Accepted { submission_id: sent.submission_id, deduped: sent.deduped })
    }

    /// Refuses a routine's fire the Bot can't take now. One it already has is never refused.
    pub(in crate::serve_startup) async fn may_take_fire(
        self: &Arc<Self>,
        slot: &SessionSlot,
        request_id: &str,
        stop: BotSignal,
    ) -> Result<(), BotSendError> {
        self.host.bind(self);
        self.durable_bot(slot.bot_id())?;
        let stop = self.bot_service.sending_stop(slot, Some(stop));
        self.may_work(slot, run_id_of(Some(request_id)), &stop).await
    }

    /// Whether the message sent to `slot` as `request_id` ended without an answer because someone stopped it.
    pub(in crate::serve_startup) async fn was_dismissed(&self, slot: &SessionSlot, request_id: &str) -> bool {
        let Ok(Some(submission_id)) = self.bot_service.submission_for_request_in(slot, request_id).await else {
            return false;
        };
        self.ended(slot, &submission_id).await == Some(TurnEnd::Dismissed)
    }

    /// How a message ended. None while its answer may still come.
    async fn ended(&self, slot: &SessionSlot, submission_id: &str) -> Option<TurnEnd> {
        let conversation = self.bot_service.conversation_in(slot).await.ok()?;
        let record = conversation.submission_by_id(submission_id.parse().ok()?).ok()??;
        if is_open(&record) {
            return None;
        }
        self.outcome(slot, submission_id).await.ok()
    }

    async fn open_conversation(&self, bot_id: &str) -> Result<DurableConversation, BotSendError> {
        self.bot_service.try_conversation(bot_id).await.map_err(|failure| send_refusal(bot_id, failure))
    }

    fn durable_bot(&self, bot_id: &str) -> Result<(), BotSendError> {
        use BotSessionErrorReason as Reason;
        if self.stopping.is_cancelled() {
            return Err(BotSendError::because(Reason::Unavailable, STOPPING));
        }
        let bot = self.get_bot(bot_id)?.filter(|_| !self.host.is_closing(bot_id));
        bot.map(drop).ok_or_else(|| BotSendError::because(Reason::BotDeleted, "This Bot no longer exists."))
    }

    /// Refuses a turn the Bot may not or can not run, in the words the CLI uses, and one that was stopped.
    /// `stop` ends the wait for the connections.
    async fn may_work(&self, slot: &SessionSlot, run: Option<&str>, stop: &BotSignal) -> Result<(), BotSendError> {
        let bot_id = slot.bot_id();
        if self.is_paused(bot_id)? {
            return Err(paused_refusal(bot_id));
        }
        // Refuse at once if the Bot has no model, and never fall back to another.
        if !self.has_model(bot_id).map_err(BotSendError::model)? {
            let message =
                format!("Bot {bot_id} has no bound model. Configure a provider and model for this Bot before sending.");
            return Err(BotSendError::because(BotSessionErrorReason::NeedsModel, message));
        }
        self.connect(slot, stop).await?;
        // Holds this thread, so a stop that comes now is only seen after it.
        let admitted = self.authority.admit(bot_id).map_err(BotSendError::model)?;
        if let Some(message) = self.spending_refusal(bot_id, run)? {
            return Err(BotSendError::because(BotSessionErrorReason::SpendingLimit, message));
        }
        self.admitted_model(&admitted, &admitted.authority().provider).map_err(BotSendError::model)?;
        let stopped = self.bot_service.before_sending(slot, Some(stop.clone()), async { Ok(()) }).await;
        stopped.map_err(|failure| send_refusal(bot_id, failure))
    }

    /// Opens the connections the Bot was given, or says which one can't be used. `stop` ends the wait.
    async fn connect(&self, slot: &SessionSlot, stop: &BotSignal) -> Result<(), BotSendError> {
        let bot_id = slot.bot_id();
        // The inner error is why a connection can't be used, a refusal like that of the access.
        let opened = async { Ok(self.open_connections(bot_id).await) };
        let opened = self.bot_service.before_sending(slot, Some(stop.clone()), opened).await;
        opened.map_err(|failure| send_refusal(bot_id, failure))?.map_err(BotSendError::model)
    }

    /// Opens the connections of a turn that waits for Resume. The check of the Bot's access comes next, and
    /// it would take one that is away for a changed access. The Bot's service ends the wait at a Stop.
    pub(super) async fn connect_to_resume(&self, bot_id: &str) -> Result<(), BotSessionFailure> {
        let refused =
            |message| BotSessionFailure { reason: Some(BotSessionErrorReason::ModelError), message, authority: None };
        self.open_connections(bot_id).await.map_err(refused)
    }

    /// Refuses a Resume while this server stops, or of a Bot that is gone.
    pub(super) fn may_resume(self: &Arc<Self>, bot_id: &str) -> Result<(), BotSendError> {
        self.host.bind(self);
        self.durable_bot(bot_id)
    }

    /// The message whose turn was cut short and waits for Resume.
    async fn interrupted(&self, bot_id: &str) -> Result<Option<SubmissionRecord>, BotSendError> {
        let conversation = self.open_conversation(bot_id).await?;
        let failed = |error: aiden_bot_runtime::durable_harness::DurableError| error.to_string();
        let first = conversation.placed_inputs().map_err(failed)?.first().copied();
        Ok(match first {
            Some(id) if conversation.running_inputs().is_empty() => {
                conversation.submission_by_id(id).map_err(failed)?
            }
            _ => None,
        })
    }

    /// Answers the messages waiting for `bot_id` when nothing else will: the server took them and
    /// stopped before their turn began. A turn that had begun waits for the person.
    pub(in crate::serve_startup) async fn answer_queued(self: &Arc<Self>, bot_id: &str) {
        self.host.bind(self);
        if self.stopping.is_cancelled() || self.is_paused(bot_id).unwrap_or(true) {
            return;
        }
        let Ok(conversation) = self.bot_service.conversation(bot_id).await else { return };
        let waits = conversation.running_inputs().is_empty()
            && conversation.placed_inputs().is_ok_and(|placed| placed.is_empty())
            && conversation.submissions_with_status("queued").is_ok_and(|queued| !queued.is_empty());
        if waits && let Err(error) = self.bot_service.resume(bot_id).await {
            let error = aiden_shared::redaction::redact_diagnostic_text(&error.to_string());
            eprintln!("aiden: Bot {bot_id} could not go on with its messages: {error}");
        }
    }

    /// Every Bot with a saved conversation.
    fn conversing_bots(&self) -> Vec<String> {
        let ids = self.bot_store.stored_ids().unwrap_or_default().into_iter();
        ids.filter(|id| self.host.has_session(id)).collect()
    }

    /// Goes on with the messages this computer took before it last stopped, and finishes deletions a
    /// stop cut short.
    pub(in crate::serve_startup) async fn answer_all_queued(self: &Arc<Self>) {
        self.host.bind(self);
        if !self.is_durable_active() {
            return;
        }
        // While another Aiden has the Bots, the messages between them are its to answer
        // (bot-durable.ts:725-734).
        let opened = self.bot_service.initialize_when_free(|error| {
            eprintln!("aiden: the Bots wait: {error}");
        });
        tokio::select! {
            () = self.stopping.cancelled() => return,
            opened = opened => if opened.is_none() { return },
        }
        self.follow_messages();
        self.answer_unsaved().await;
    }

    /// Tries again to answer the messages whose turn could not start.
    pub(in crate::serve_startup) async fn answer_unsaved(self: &Arc<Self>) {
        for bot_id in self.conversing_bots() {
            self.answer_queued(&bot_id).await;
        }
    }

    /// Returns once a message's turn ended, or it can't go on until the person acts.
    pub(in crate::serve_startup) async fn settled(
        self: &Arc<Self>,
        bot_id: &str,
        submission_id: &str,
    ) -> Result<TurnEnd, String> {
        let id: u64 = submission_id.parse().map_err(|_| "This reply is no longer tracked.".to_owned())?;
        let slot = SessionSlot::main(bot_id);
        let (mut held, mut ran) = (false, false);
        loop {
            let changed = self.host.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.host.is_closing(bot_id) {
                return Ok(TurnEnd::Dismissed);
            }
            if self.stopping.is_cancelled() {
                return Ok(TurnEnd::Interrupted);
            }
            let conversation = self.bot_service.conversation(bot_id).await?;
            let mut changes = conversation.changes();
            let Some(record) = conversation.submission_by_id(id).map_err(|error| error.to_string())? else {
                return Err("This reply is no longer tracked.".to_owned());
            };
            if !is_open(&record) {
                return self.outcome(&slot, submission_id).await;
            }
            let placed = conversation.placed_inputs().map_err(|error| error.to_string())?;
            let stuck = conversation.running_inputs().is_empty() && (!placed.is_empty() || self.is_paused(bot_id)?);
            if stuck && held {
                if let Some(cause) = conversation.last_failure().filter(|_| ran && record.status == "placed") {
                    let cause = aiden_shared::redaction::redact_diagnostic_text(&cause.to_string());
                    eprintln!("aiden: the answer of Bot {bot_id} could not be saved: {cause}");
                    // An answer that is on disk was only not marked as the end of its turn.
                    return match self.outcome(&slot, submission_id).await? {
                        TurnEnd::Interrupted => Err(NOT_SAVED.to_owned()),
                        end => Ok(end),
                    };
                }
                return Ok(if record.status == "placed" { TurnEnd::Interrupted } else { TurnEnd::Queued });
            }
            held = stuck;
            ran |= !stuck;
            if stuck {
                sleep(SETTLING).await;
                continue;
            }
            tokio::select! {
                () = changed => {}
                _ = changes.recv() => {}
                () = sleep(LOOK_AGAIN) => {}
            }
        }
    }

    async fn outcome(&self, slot: &SessionSlot, submission_id: &str) -> Result<TurnEnd, String> {
        Ok(match self.bot_service.reply_outcome_in(slot, submission_id, BotSignal::new()).await? {
            BotReplyOutcome::Completed { text } => TurnEnd::Completed { reply: text },
            BotReplyOutcome::Failed { error, reason, detail } => TurnEnd::Failed { error, reason, detail },
            BotReplyOutcome::Interrupted { settled: true } => TurnEnd::Dismissed,
            BotReplyOutcome::Interrupted { settled: false } => TurnEnd::Interrupted,
        })
    }

    /// Waits until the run of a routine in its own conversation ended. When the server stops first, the run
    /// is looked at again by the next one.
    pub(in crate::serve_startup) async fn routine_settled(
        &self,
        slot: &SessionSlot,
        submission_id: &str,
    ) -> Result<TurnEnd, String> {
        tokio::select! {
            end = self.outcome(slot, submission_id) => end,
            () = self.stopping.cancelled() => Ok(TurnEnd::Interrupted),
        }
    }

    /// Ends the run of a routine in its own conversation for good.
    pub(in crate::serve_startup) async fn cancel_routine(self: &Arc<Self>, slot: &SessionSlot, submission_id: &str) {
        if let Err(failure) = self.bot_service.stop_routine_turn(slot, submission_id).await {
            let error = aiden_shared::redaction::redact_diagnostic_text(&failure.message);
            eprintln!("aiden: a routine of Bot {} could not be cancelled: {error}", slot.bot_id());
        }
        self.bot_changed(slot.bot_id());
    }

    /// Ends an interrupted turn without an answer. Repeating it does nothing.
    pub async fn dismiss_durable(self: &Arc<Self>, bot_id: &str, request_id: Option<&str>) -> Result<Value, String> {
        self.host.bind(self);
        self.durable_bot(bot_id)?;
        let dismissed = match request_id {
            Some(request_id) => self.bot_service.try_dismiss_request(bot_id, request_id).await.map(|_| ()),
            None => self.bot_service.dismiss(bot_id).await.map_err(|message| BotSessionFailure {
                reason: None,
                message,
                authority: None,
            }),
        };
        dismissed.map_err(|failure| send_refusal(bot_id, failure))?;
        self.answer_queued(bot_id).await;
        let session = self.durable_session_snapshot(bot_id).await?;
        self.bot_changed(bot_id);
        Ok(json!({ "botId": bot_id, "dismissed": true, "requestId": request_id, "session": session }))
    }

    /// Goes on with an interrupted turn as the same message: its attachments, and for a routine its
    /// approved reads, run limit and refusals. Waits for the answer.
    pub async fn resume_durable(self: &Arc<Self>, bot_id: &str, request_id: Option<&str>) -> Result<Value, String> {
        self.resume_and_answer(bot_id, request_id).await?
    }

    /// The inner error is why the turn failed.
    async fn resume_and_answer(
        self: &Arc<Self>,
        bot_id: &str,
        request_id: Option<&str>,
    ) -> Result<Result<Value, String>, String> {
        let Some(submission_id) = self.start_resume(bot_id, request_id).await? else {
            let session = self.durable_session_snapshot(bot_id).await?;
            return Ok(Ok(json!({
                "deduped": true,
                "status": "completed",
                "requestId": request_id,
                "session": session,
            })));
        };
        self.answer(bot_id, &submission_id, request_id, false).await
    }

    /// Starts the interrupted turn again and returns its submission id. None when `request_id` did so
    /// before.
    pub(in crate::serve_startup) async fn start_resume(
        self: &Arc<Self>,
        bot_id: &str,
        request_id: Option<&str>,
    ) -> Result<Option<String>, BotSendError> {
        self.may_resume(bot_id)?;
        let slot = SessionSlot::main(bot_id);
        let stop = self.bot_service.sending_stop(&slot, None);
        let waiting = self.interrupted(bot_id).await?;
        if let Some(waiting) = &waiting {
            self.may_work(&slot, run_id_of(Some(&name_of(waiting))), &stop).await?;
        } else if self.is_paused(bot_id)? {
            return Err(paused_refusal(bot_id));
        }
        let resumed = self
            .bot_service
            .try_resume_with_options(bot_id, request_id, None)
            .await
            .map_err(|failure| send_refusal(bot_id, failure))?;
        if resumed.replayed {
            return Ok(None);
        }
        if let Some(blocked) = resumed.blocked {
            let message = format!("Bot {bot_id} may not go on with this turn: {blocked}.");
            return Err(BotSendError::because(BotSessionErrorReason::AccessChanged, message));
        }
        match waiting.filter(|_| resumed.resumed) {
            Some(waiting) => Ok(Some(waiting.id.to_string())),
            None if stop.aborted() => Err(BotSendError::because(BotSessionErrorReason::Unavailable, SEND_STOPPED)),
            None => Err(format!("Bot {bot_id} has no interrupted turn to resume.").into()),
        }
    }

    /// Stops what `bot_id` does now, in its durable session or an old chat. A stopped turn is over.
    pub(in crate::serve_startup) async fn stop_bot_active_turns(self: &Arc<Self>, bot_id: &str) {
        self.host.bind(self);
        if self.is_durable_active()
            && let Err(failure) = self.bot_service.stop_with_outcome(bot_id, BotStopTarget::Current).await
        {
            eprintln!(
                "aiden: Bot {bot_id} could not be stopped: {}",
                aiden_shared::redaction::redact_diagnostic_text(&failure.message)
            );
        }
        self.stop_old_chats(bot_id).await;
        self.bot_changed(bot_id);
    }

    /// Stops the turns of the Bot's chats from before durable sessions.
    pub(in crate::serve_startup) async fn stop_old_chats(&self, bot_id: &str) {
        let Ok(chats) = self.chat_store.list(None) else { return };
        let bot_chat_ids: Vec<String> = chats
            .iter()
            .filter(|c| c.get("botId").and_then(aiden_json::Value::as_str) == Some(bot_id))
            .filter_map(|c| c.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
            .collect();
        for cid in &bot_chat_ids {
            self.daemon_chats.cancel_chat(cid, "user_stop").await;
        }
        for cid in &bot_chat_ids {
            let _ = self.daemon_chats.wait_for_chat_idle(cid).await;
        }
    }

    /// The name of the turn `bot_id` was cut off from, if one waits for Resume. None while that turn still
    /// ends: main's answer to a pause has no turn in it and never waits for one.
    pub(in crate::serve_startup) async fn interrupted_turn(&self, bot_id: &str) -> Option<String> {
        if self.bot_service.is_suspending(bot_id) {
            return None;
        }
        let conversation = self.bot_service.conversation(bot_id).await.ok()?;
        if !conversation.running_inputs().is_empty() {
            return None;
        }
        let first = conversation.placed_inputs().ok()?.first().copied()?;
        conversation.submission_by_id(first).ok()?.as_ref().map(name_of)
    }

    /// Ends one message for good, whether it waits, runs or was cut short. With `keep_waiting` a
    /// message that has not started still gets its answer.
    pub(in crate::serve_startup) async fn cancel_submission(
        self: &Arc<Self>,
        bot_id: &str,
        submission_id: &str,
        keep_waiting: bool,
    ) {
        if let Err(error) = self.try_cancel_submission(bot_id, submission_id, keep_waiting).await {
            eprintln!("aiden: a message of Bot {bot_id} could not be cancelled: {error}");
        }
        self.bot_changed(bot_id);
        self.answer_queued(bot_id).await;
    }

    async fn try_cancel_submission(&self, bot_id: &str, submission_id: &str, keep_waiting: bool) -> Result<(), String> {
        let id: u64 = submission_id.parse().map_err(|_| "Unknown message.".to_owned())?;
        let conversation = self.bot_service.conversation(bot_id).await?;
        let record = conversation.submission_by_id(id).map_err(|error| error.to_string())?;
        if keep_waiting && record.is_some_and(|record| record.status == "queued") {
            return Ok(());
        }
        let failed = |failure: BotSessionFailure| failure.message;
        if self.bot_service.try_withdraw(bot_id, submission_id, false).await.map_err(failed)?
            != BotWithdrawResult::Started
        {
            return Ok(());
        }
        let target = BotStopTarget::SubmissionOnly(submission_id);
        let _ = self.bot_service.stop_with_outcome(bot_id, target).await.map_err(failed)?;
        let conversation = self.bot_service.conversation(bot_id).await?;
        let waits = conversation.running_inputs().is_empty()
            && conversation.placed_inputs().map_err(|error| error.to_string())?.first() == Some(&id);
        if waits {
            self.bot_service.dismiss(bot_id).await?;
        }
        Ok(())
    }
}
