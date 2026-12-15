//! The long-poll loop: receive, handle, then durably advance the offset.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{CoreError, ERROR_SLEEP_MS, Inner, MAX_UPDATE_ATTEMPTS, retry_pause_ms};
use crate::bot_api::{TelegramMessage, TelegramUpdate};

const POLL_TIMEOUT_SECONDS: u64 = 30;

/// Consecutive failures of the update Telegram keeps redelivering. `admitted` sticks once the
/// Bot accepted its turn without a reply row: from then on only a successful admission settles it.
struct FailingUpdate {
    update_id: i64,
    attempts: u32,
    admitted: bool,
}

fn source_message(update: &TelegramUpdate) -> Option<&TelegramMessage> {
    update
        .message
        .as_ref()
        .or(update.edited_message.as_ref())
        .or_else(|| update.callback_query.as_ref().and_then(|callback| callback.message.as_ref()))
}

impl Inner {
    /// A failure from a session that was already stopped must not touch the one that replaced it,
    /// so every session owns a token and checks it under the state lock.
    pub(super) fn begin_polling(self: &Arc<Self>) {
        let session = CancellationToken::new();
        {
            let mut state = self.state();
            state.started = true;
            state.last_error = None;
            state.bot_username = None;
            state.processing_updates = false;
            state.session = Some(session.clone());
        }
        let core = Arc::clone(self);
        tokio::spawn(async move {
            let polling = tokio::spawn({
                let core = Arc::clone(&core);
                let session = session.clone();
                async move { core.run_poll_loop(session).await }
            });
            let cause = match polling.await {
                Ok(Ok(())) => return,
                Ok(Err(cause)) => cause,
                Err(panic) => panic.to_string(),
            };
            if core.fail_session(&session, &cause) {
                core.record_diagnostic("error", &cause);
                core.host.error("Telegram polling stopped unexpectedly.", Some(&cause));
            }
        });
    }

    /// End a session that cannot poll any more. False when it was already stopped.
    fn fail_session(&self, session: &CancellationToken, cause: &str) -> bool {
        let _lifecycle = self.lifecycle();
        {
            let mut state = self.state();
            if session.is_cancelled() {
                return false;
            }
            state.started = false;
            state.last_error = Some(cause.to_owned());
        }
        self.host.release_ownership();
        true
    }

    /// Record the outcome of the latest request, unless the session was replaced meanwhile.
    fn set_last_error(&self, session: &CancellationToken, error: Option<&str>) {
        let mut state = self.state();
        if !session.is_cancelled() {
            state.last_error = error.map(str::to_owned);
        }
    }

    fn set_processing(&self, session: &CancellationToken, processing: bool) {
        let mut state = self.state();
        if !session.is_cancelled() {
            state.processing_updates = processing;
        }
    }

    async fn greet(&self, session: &CancellationToken) -> Result<(), CoreError> {
        let me = self.host.api().get_me(Some(session.clone())).await?;
        let topics_enabled = me.has_topics_enabled == Some(true);
        {
            let mut state = self.state();
            if session.is_cancelled() {
                return Ok(());
            }
            state.bot_username.clone_from(&me.username);
            state.bot_topics_enabled = Some(topics_enabled);
        }
        self.host.info(&format!("Telegram bot connected as @{}.", me.username.as_deref().unwrap_or("undefined")));
        let settings = self.host.config().get_settings().await?;
        if settings.telegram_threaded_mode == Some(true) && !topics_enabled {
            self.record_diagnostic(
                "warning",
                "Private-chat threads are enabled in Aiden but disabled for this bot. Enable Threaded Mode in BotFather.",
            );
        } else if let Some(owner) = settings.telegram_allowed_user_id {
            self.provision_threads(owner).await;
        }
        self.refresh_commands().await;
        Ok(())
    }

    pub(super) async fn provision_threads(&self, chat_id: i64) {
        if let Err(cause) = self.host.ensure_thread_targets(chat_id).await {
            self.host.warn(&format!("Telegram thread provisioning is unavailable: {cause}"));
        }
    }

    async fn run_poll_loop(self: Arc<Self>, session: CancellationToken) -> Result<(), String> {
        if let Err(cause) = self.greet(&session).await {
            let cause = cause.to_string();
            if self.fail_session(&session, &cause) {
                self.host.error("Telegram getMe failed.", Some(&cause));
            }
            return Ok(());
        }
        if session.is_cancelled() {
            return Ok(());
        }

        let mut offset = self.host.config().get_offset().await?;
        let mut failing: Option<FailingUpdate> = None;

        while !session.is_cancelled() {
            let updates = match self.host.api().get_updates(offset, POLL_TIMEOUT_SECONDS, Some(session.clone())).await {
                Ok(updates) => updates,
                Err(cause) => {
                    if session.is_cancelled() {
                        break;
                    }
                    self.set_last_error(&session, Some(&cause.message));
                    self.record_diagnostic("error", &cause.message);
                    self.host.error("Telegram getUpdates failed.", Some(&cause.message));
                    self.host.sleep(ERROR_SLEEP_MS, session.clone()).await;
                    continue;
                }
            };

            self.set_last_error(&session, None);
            self.set_processing(&session, true);
            for update in &updates {
                // Telegram redelivers whatever a stopped session did not acknowledge.
                if session.is_cancelled() {
                    break;
                }
                if offset.is_some_and(|next| update.update_id < next) {
                    continue;
                }
                if let Err(cause) = self.handle_update(update).await
                    && !self.settle_failed_update(update, &cause, &mut failing).await
                {
                    // Telegram answers the next poll at once while the update is pending,
                    // so wait (longer each time) before asking for it again.
                    let attempts = failing.as_ref().map_or(1, |f| f.attempts);
                    self.host.sleep(retry_pause_ms(attempts), session.clone()).await;
                    break;
                }
                failing = None;
                // Persist the resume offset ONLY after successful handling, so a failed
                // update is retried on the next poll.
                offset = Some(update.update_id + 1);
                self.persist_offset(&session, update.update_id).await;
            }
            self.set_processing(&session, false);
            self.try_dispatch();
        }
        Ok(())
    }

    /// Report an update that can never succeed to its chat. True when polling may move past it.
    async fn settle_failed_update(
        &self,
        update: &TelegramUpdate,
        cause: &CoreError,
        failing: &mut Option<FailingUpdate>,
    ) -> bool {
        let message = source_message(update);
        if let (CoreError::Capacity(_), Some(message)) = (cause, message) {
            let text = cause.to_string();
            if let Some(callback) = &update.callback_query {
                self.answer_quietly(&callback.id, &text).await;
            }
            self.say_quietly(message.chat.id, message.message_thread_id, text).await;
            return true;
        }
        self.host.error(&format!("Telegram handleUpdate failed for {}.", update.update_id), Some(&cause.to_string()));
        let same = failing.as_ref().filter(|f| f.update_id == update.update_id);
        let attempts = same.map_or(0, |f| f.attempts) + 1;
        let admitted = same.is_some_and(|f| f.admitted) || cause.is_admitted_unrecorded();
        *failing = Some(FailingUpdate { update_id: update.update_id, attempts, admitted });
        if admitted || (attempts < MAX_UPDATE_ATTEMPTS && !cause.is_terminal_bot_session()) {
            return false;
        }
        // The update fails the same way every time: tell the chat and move past it,
        // so one poison update cannot block the whole profile.
        let text = format!("⚠️ Error: {cause}");
        if let Some(callback) = &update.callback_query {
            self.answer_quietly(&callback.id, &text).await;
        }
        if let Some(message) = message {
            self.say_quietly(message.chat.id, message.message_thread_id, text).await;
        }
        true
    }

    /// Polling cannot safely advance until storage takes the offset.
    async fn persist_offset(&self, session: &CancellationToken, update_id: i64) {
        while !session.is_cancelled() {
            let Err(cause) = self.host.config().persist_offset(update_id + 1).await else {
                return;
            };
            self.set_last_error(session, Some(&cause));
            self.record_diagnostic("error", &cause);
            self.host.error(&format!("Telegram offset persistence failed for {update_id}."), Some(&cause));
            // Fail closed rather than leave inference running while remote Stop is blocked.
            let already_stopping =
                self.state().dispatch_cancellation.as_ref().is_some_and(|dispatch| dispatch.token.is_cancelled());
            if !already_stopping && let Err(cause) = self.abort_turn_where(|_| true, None).await {
                self.host.error("Telegram could not stop work after offset storage failed.", Some(&cause));
            }
            self.host.sleep(ERROR_SLEEP_MS, session.clone()).await;
        }
    }
}
