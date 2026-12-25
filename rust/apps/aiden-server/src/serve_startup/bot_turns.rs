//! The turns of durable Bots on `aiden serve`: each Bot answers its messages one at a time, in the
//! order they came (`send`, `resume`, `dismiss` and `stop` in
//! `main/services/bot-runtime/bot-session-service.ts`).

use std::sync::Arc;

use aiden_bot_runtime::bot_input_entry::BOT_ROUTINE_INPUT_KIND;
use aiden_remote_host::util::BoxFut;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::CliBots;
use super::bot_turn_run::{DurableTurnError, DurableTurnParams};
use super::phone_session::phone_view;
use crate::active_bot_turns::{ActiveBotTurn, WAITS_FOR_RESUME, already_running};
use crate::bot_sessions::{BotInput, Submission, TurnEnd};

/// Why a Bot takes no message (`BotSessionError`).
#[derive(Debug, Clone)]
pub(crate) struct BotSendError {
    /// main's reason code, when there is one.
    pub(crate) reason: Option<&'static str>,
    pub(crate) message: String,
}

impl From<String> for BotSendError {
    fn from(message: String) -> Self {
        Self { reason: None, message }
    }
}

impl From<BotSendError> for String {
    fn from(error: BotSendError) -> Self {
        error.message
    }
}

/// A message the Bot has.
pub(crate) struct Accepted {
    pub(crate) submission_id: String,
    /// It was sent before.
    pub(crate) deduped: bool,
}

/// A turn that is about to run.
struct StartedTurn {
    input: BotInput,
    cancel: CancellationToken,
    /// Lets the Bot's next turn start once dropped.
    running: ActiveBotTurn,
    /// The Resume that runs it again.
    resumed_by: Option<String>,
}

fn paused_refusal(bot_id: &str) -> BotSendError {
    BotSendError { reason: Some("paused_by_person"), message: format!("paused_by_person: Bot {bot_id} is paused.") }
}

fn run_id_of(request_id: Option<&str>) -> Option<&str> {
    request_id.filter(|id| id.starts_with("routine:"))
}

/// Answers `first`, then every message waiting for `bot_id`.
fn answer_all(bots: Arc<CliBots>, bot_id: String, first: Option<StartedTurn>) -> BoxFut<'static, ()> {
    Box::pin(async move {
        let mut turn = first.or_else(|| bots.start_next(&bot_id));
        while let Some(started) = turn {
            bots.run_turn(&bot_id, started).await;
            turn = bots.start_next(&bot_id);
        }
    })
}

impl CliBots {
    /// The durable session of `bot_id`, with whether it can take a message.
    pub async fn durable_session_snapshot(&self, bot_id: &str) -> Result<Value, String> {
        self.sessions.snapshot(bot_id)
    }

    /// Sends one message to a durable Bot and waits for its answer. The Bot answers the messages it
    /// already has first.
    pub async fn send_durable(
        self: &Arc<Self>,
        bot_id: &str,
        text: &str,
        request_id: Option<&str>,
        attachments: Option<Vec<Value>>,
    ) -> Result<Value, String> {
        let input = BotInput {
            attachments: attachments.unwrap_or_default(),
            ..BotInput::new(text, request_id, self.clock.now_ms())
        };
        self.send_and_wait(bot_id, input, false).await
    }

    /// Sends `input` and waits until its turn ends, or it can't go on until the person acts.
    pub(super) async fn send_and_wait(
        self: &Arc<Self>,
        bot_id: &str,
        input: BotInput,
        if_idle: bool,
    ) -> Result<Value, String> {
        let request_id = input.request_id.clone();
        let sent = self.accept(bot_id, input, if_idle)?;
        self.answer(bot_id, &sent.submission_id, request_id.as_deref(), sent.deduped).await?
    }

    /// Sends a phone's message. A turn that fails is part of the conversation, not of this request:
    /// the phone finds it there with its Retry, and not why (aiden-remote-bot-session.ts:4032).
    pub(super) async fn send_from_phone(
        self: &Arc<Self>,
        bot_id: &str,
        text: &str,
        key: &str,
    ) -> Result<Value, String> {
        let sent = self.accept(bot_id, BotInput::new(text, Some(key), self.clock.now_ms()), false)?;
        let answer = self.answer(bot_id, &sent.submission_id, Some(key), sent.deduped).await?;
        self.answer_for_phone(bot_id, &sent.submission_id, key, answer)
    }

    /// Goes on with an interrupted turn for a phone, whose failure is told the same way.
    pub(super) async fn resume_from_phone(self: &Arc<Self>, bot_id: &str, key: &str) -> Result<Value, String> {
        let answer = self.resume_and_answer(bot_id, Some(key)).await?;
        self.answer_for_phone(bot_id, key, key, answer)
    }

    fn answer_for_phone(
        &self,
        bot_id: &str,
        submission_id: &str,
        key: &str,
        answer: Result<Value, String>,
    ) -> Result<Value, String> {
        let mut answer = answer.unwrap_or_else(
            |_| json!({ "status": "failed", "kind": "failed", "submissionId": submission_id, "requestId": key }),
        );
        answer["session"] = phone_view(self.sessions.snapshot(bot_id)?);
        Ok(answer)
    }

    /// Waits until the message was answered. The inner error is why its turn failed.
    async fn answer(
        &self,
        bot_id: &str,
        submission_id: &str,
        request_id: Option<&str>,
        deduped: bool,
    ) -> Result<Result<Value, String>, String> {
        let end = self.sessions.settled(bot_id, submission_id).await?;
        let (status, reply) = match end {
            Some(Submission::Completed { reply }) => ("completed", Some(reply)),
            Some(Submission::Interrupted) => ("interrupted", None),
            Some(Submission::Pending { .. }) => ("queued", None),
            Some(Submission::Failed { error, .. }) => return Ok(Err(error)),
            Some(Submission::Dismissed | Submission::Unknown) | None => ("dismissed", None),
        };
        let session = self.sessions.snapshot(bot_id).unwrap_or(Value::Null);
        let mut answer = json!({
            "status": status,
            "kind": status,
            "deduped": deduped,
            "submissionId": submission_id,
            "requestId": request_id,
            "session": session,
        });
        if let Some(reply) = reply {
            answer["reply"] = json!(reply);
        }
        Ok(Ok(answer))
    }

    /// Takes a message for `bot_id`. It is on disk when this returns, and the Bot answers it after
    /// the ones before it (bot-session-service.ts:1360-1520). `if_idle` refuses a Bot with work left.
    pub(crate) fn accept(
        self: &Arc<Self>,
        bot_id: &str,
        input: BotInput,
        if_idle: bool,
    ) -> Result<Accepted, BotSendError> {
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        let fire = input.kind == BOT_ROUTINE_INPUT_KIND;
        let known = |session: &crate::bot_sessions::Session| {
            input.request_id.as_deref().is_some_and(|request_id| session.knows(request_id, fire))
        };
        let accepted = |deduped| Accepted { submission_id: input.submission_id.clone(), deduped };
        if self.sessions.read(bot_id, known)? {
            // It may wait since its turn could not start.
            self.sessions.start_again(bot_id);
            self.answer_queued(bot_id);
            return Ok(accepted(true));
        }
        if self.is_paused(bot_id)? {
            return Err(paused_refusal(bot_id));
        }
        self.verify_bot_authority(bot_id)?;
        let name = bot.get("name").and_then(Value::as_str);
        if let Some(message) = self.spending.refusal(bot_id, name, run_id_of(input.request_id.as_deref()))? {
            return Err(BotSendError { reason: Some("spending_limit"), message });
        }
        // Refuse at once if the Bot has no bound model, and never fall back to another.
        self.resolve_bound_bot_model(bot_id, &bot).map_err(|message| BotSendError {
            reason: message.contains("has no bound model").then_some("needs_model"),
            message,
        })?;
        let now = self.clock.now_ms();
        let deduped = self.sessions.update(bot_id, |session| {
            if known(session) {
                return Ok::<_, BotSendError>(true);
            }
            if session.interrupted().is_some() {
                // The person's next message drops the turn that waits (bot-session-service.ts:1452).
                if !input.by_person() {
                    return Err(BotSendError { reason: Some("bot_paused"), message: WAITS_FOR_RESUME.to_owned() });
                }
                let _ = session.dismiss(now);
            }
            if if_idle && session.busy() {
                return Err(already_running(bot_id).into());
            }
            session.queue(&input)?;
            Ok(false)
        })?;
        self.answer_queued(bot_id);
        Ok(accepted(deduped))
    }

    /// Answers the messages waiting for `bot_id`, unless its turn already does or must wait.
    pub(super) fn answer_queued(self: &Arc<Self>, bot_id: &str) {
        tokio::spawn(answer_all(Arc::clone(self), bot_id.to_owned(), None));
    }

    /// Goes on with the messages this computer took before it last stopped.
    pub(super) fn answer_all_queued(self: &Arc<Self>) {
        if self.is_durable_active() {
            for bot_id in self.sessions.with_queued_messages() {
                self.answer_queued(&bot_id);
            }
        }
    }

    /// Tries again to answer the messages whose turn could not start.
    pub(super) fn answer_unsaved(self: &Arc<Self>) {
        for bot_id in self.sessions.not_started() {
            self.answer_queued(&bot_id);
        }
    }

    fn start_next(&self, bot_id: &str) -> Option<StartedTurn> {
        if self.is_paused(bot_id).unwrap_or(true) {
            return None;
        }
        let (cancel, now) = (CancellationToken::new(), self.clock.now_ms());
        let started = self.sessions.update(bot_id, |session| {
            let Some(input) = session.next() else { return Ok::<_, String>(None) };
            // Refused while a stopped turn still winds down; that turn's loop comes back here.
            let Ok(running) = self.active_durable_turns.begin(bot_id, &input.submission_id, &cancel) else {
                return Ok(None);
            };
            session.start(&input, now)?;
            Ok(Some((input, running)))
        });
        if let Err(error) = &started {
            self.sessions.not_saved(bot_id, None, error);
        }
        let (input, running) = started.ok().flatten()?;
        Some(StartedTurn { input, cancel, running, resumed_by: None })
    }

    async fn run_turn(self: &Arc<Self>, bot_id: &str, turn: StartedTurn) {
        let StartedTurn { input, cancel, running, resumed_by } = turn;
        self.sessions.emit(bot_id);
        let ran = self.answer_input(bot_id, &input, &cancel).await;
        // A pause that came while the turn started also leaves it for Resume.
        let cut_short = cancel.is_cancelled() || self.is_paused(bot_id).unwrap_or(false);
        let end = match ran {
            Ok(()) => TurnEnd::Completed,
            Err(_) if cut_short => TurnEnd::Interrupted,
            Err(DurableTurnError { message, model_error, partial_text }) => {
                TurnEnd::Failed { error: message, model_error, partial_text }
            }
        };
        let now = self.clock.now_ms();
        let ended = self.sessions.update(bot_id, |session| {
            Ok::<_, String>(session.end(&input.submission_id, &end, resumed_by.as_deref(), now))
        });
        if let Err(error) = &ended {
            self.sessions.not_saved(bot_id, Some(&input.submission_id), error);
        }
        drop(running);
        if ended == Ok(true) && end == TurnEnd::Completed {
            self.signals.record_activity(bot_id, now, json!({ "kind": "completed" })).await;
        } else {
            self.signals.notify();
        }
        self.sessions.emit(bot_id);
    }

    async fn answer_input(
        self: &Arc<Self>,
        bot_id: &str,
        input: &BotInput,
        cancel: &CancellationToken,
    ) -> Result<(), DurableTurnError> {
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        let grant = self.verify_bot_authority(bot_id)?;
        self.execute_durable_turn(DurableTurnParams { bot_id, bot: &bot, grant: &grant, input, cancel }).await
    }

    /// Ends an interrupted turn without an answer. Repeating it does nothing.
    pub async fn dismiss_durable(self: &Arc<Self>, bot_id: &str, request_id: Option<&str>) -> Result<Value, String> {
        let now = self.clock.now_ms();
        self.sessions.update(bot_id, |session| {
            if session.interrupted().is_some() {
                let _ = session.dismiss(now);
            }
            Ok::<_, String>(())
        })?;
        self.sessions.emit(bot_id);
        let session = self.sessions.snapshot(bot_id)?;
        self.answer_queued(bot_id);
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
        let completed = |session: &crate::bot_sessions::Session| {
            request_id.is_some_and(|id| matches!(session.submission(id, false), Submission::Completed { .. }))
        };
        if self.sessions.read(bot_id, completed)? {
            let session = self.sessions.snapshot(bot_id)?;
            return Ok(Ok(json!({
                "deduped": true,
                "status": "completed",
                "requestId": request_id,
                "session": session,
            })));
        }
        let submission_id = self.start_resume(bot_id, request_id).await?;
        self.answer(bot_id, &submission_id, request_id, false).await
    }

    /// Starts the interrupted turn again and returns its submission id.
    pub(super) async fn start_resume(
        self: &Arc<Self>,
        bot_id: &str,
        request_id: Option<&str>,
    ) -> Result<String, BotSendError> {
        if self.is_paused(bot_id)? {
            return Err(paused_refusal(bot_id));
        }
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        self.verify_bot_authority(bot_id)?;
        let nothing = || BotSendError::from(format!("Bot {bot_id} has no interrupted turn to resume."));
        let waiting = self.sessions.read(bot_id, |session| session.interrupted().map(ToOwned::to_owned))?;
        let waiting = waiting.ok_or_else(nothing)?;
        let name = bot.get("name").and_then(Value::as_str);
        if let Some(message) = self.spending.refusal(bot_id, name, run_id_of(Some(&waiting)))? {
            return Err(BotSendError { reason: Some("spending_limit"), message });
        }
        self.resolve_bound_bot_model(bot_id, &bot)?;
        // The turn a pause or Stop just cut short may still be winding down.
        self.active_durable_turns.idle(bot_id).await;
        let (cancel, now) = (CancellationToken::new(), self.clock.now_ms());
        let (input, running) = self.sessions.update(bot_id, |session| {
            let input = session.resume(now).filter(|input| input.submission_id == waiting).ok_or_else(nothing)?;
            let running = self.active_durable_turns.begin(bot_id, &input.submission_id, &cancel)?;
            Ok::<_, BotSendError>((input, running))
        })?;
        let turn = StartedTurn { input, cancel, running, resumed_by: request_id.map(ToOwned::to_owned) };
        tokio::spawn(answer_all(Arc::clone(self), bot_id.to_owned(), Some(turn)));
        Ok(waiting)
    }

    /// Stops the turn `bot_id` runs, in a durable session or an old chat. A durable turn then waits
    /// for Resume; its submission id is returned.
    pub(super) async fn stop_bot_active_turns(&self, bot_id: &str) -> Option<String> {
        let interrupted = self.sessions.update(bot_id, |session| Ok::<_, String>(session.interrupt())).ok().flatten();
        let _ = self.active_durable_turns.cancel(bot_id);
        if let Ok(chats) = self.chat_store.list(None) {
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
        self.sessions.emit(bot_id);
        interrupted
    }

    /// Ends one message for good, whether it waits, runs or was cut short. With `keep_waiting` a
    /// message that has not started still gets its answer.
    pub(super) fn cancel_submission(self: &Arc<Self>, bot_id: &str, submission_id: &str, keep_waiting: bool) {
        let now = self.clock.now_ms();
        let ran = self.sessions.update(bot_id, |session| {
            let waiting = keep_waiting && session.is_queued(submission_id);
            if waiting || session.withdraw(submission_id) {
                return Ok::<_, String>(false);
            }
            let ran = session.running() == Some(submission_id);
            if ran || session.interrupted() == Some(submission_id) {
                let _ = session.dismiss(now);
            }
            Ok(ran)
        });
        if ran == Ok(true) {
            let _ = self.active_durable_turns.cancel(bot_id);
        }
        self.sessions.emit(bot_id);
        self.answer_queued(bot_id);
    }
}
