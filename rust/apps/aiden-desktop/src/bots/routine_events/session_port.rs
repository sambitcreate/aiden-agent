//! What Bot routines need of the Bots' sessions.

use std::sync::Arc;

use aiden_bot_runtime::bot_session_service::{
    BotReplyOutcome, BotSendInput, BotSendResult, BotSessionFailure, BotSessionService,
    BotSessionState as RuntimeSessionState,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::scheduled_routines::{BotRoutineFiled, BotRoutineReport};
use async_trait::async_trait;

use crate::bots::runtime::DesktopBotRuntime;

/// Async session boundary the Bot routine executor talks to. Production wraps the real
/// [`BotSessionService`]; tests can substitute a scripted session without a model runtime.
#[async_trait]
pub trait DesktopRoutineSessionPort: Send + Sync {
    /// Waits for what a claim for `bot_id` reads. `stop` ends the wait.
    async fn prepare_claim(
        &self,
        _slot: &SessionSlot,
        _connector_server_id: Option<String>,
        _stop: BotSignal,
    ) -> Result<(), BotSessionFailure> {
        Ok(())
    }
    async fn routine_state(&self, slot: &SessionSlot) -> Result<RuntimeSessionState, String>;
    async fn try_send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, BotSessionFailure>;
    async fn reply_outcome(
        &self,
        slot: &SessionSlot,
        submission_id: &str,
        signal: BotSignal,
    ) -> Result<BotReplyOutcome, String>;
    async fn mark_silent(&self, slot: &SessionSlot, submission_id: &str) -> Result<(), String>;
    /// Write what a routine did into the chat, once a run.
    async fn append_routine_report(&self, bot_id: &str, report: BotRoutineReport) -> Result<(), String>;
    async fn submission_for_request(&self, slot: &SessionSlot, request_id: &str) -> Result<Option<String>, String>;
    async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String>;
    async fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> bool;
    async fn consume_routine_no_update(&self, _slot: &SessionSlot, _request_id: &str) -> Result<bool, String> {
        Ok(false)
    }
}

/// Remove a deleted routine's own conversation.
pub(super) async fn remove_conversation(bots: Option<&Arc<DesktopBotRuntime>>, bot_id: &str, routine_id: &str) {
    let Some(bots) = bots else { return };
    if let Err(error) = bots.sessions.destroy_routine(&SessionSlot::of(bot_id, Some(routine_id))).await {
        eprintln!("bots: A deleted routine's conversation was not removed: {error}");
    }
}

/// Real desktop session adapter over [`BotSessionService`].
pub struct DesktopBotSessionPort {
    pub sessions: BotSessionService,
}

#[async_trait]
impl DesktopRoutineSessionPort for DesktopBotSessionPort {
    async fn prepare_claim(
        &self,
        slot: &SessionSlot,
        connector_server_id: Option<String>,
        stop: BotSignal,
    ) -> Result<(), BotSessionFailure> {
        self.sessions.prepare_claim(slot, connector_server_id, stop).await
    }

    async fn routine_state(&self, slot: &SessionSlot) -> Result<RuntimeSessionState, String> {
        self.sessions.routine_state_in(slot).await
    }

    async fn try_send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, BotSessionFailure> {
        self.sessions.try_send(bot_id, input).await
    }

    async fn reply_outcome(
        &self,
        slot: &SessionSlot,
        submission_id: &str,
        signal: BotSignal,
    ) -> Result<BotReplyOutcome, String> {
        self.sessions.reply_outcome_in(slot, submission_id, signal).await
    }

    async fn mark_silent(&self, slot: &SessionSlot, submission_id: &str) -> Result<(), String> {
        self.sessions.mark_silent_in(slot, submission_id).await
    }

    async fn append_routine_report(&self, bot_id: &str, report: BotRoutineReport) -> Result<(), String> {
        self.sessions.append_routine_report(bot_id, report).await
    }

    async fn submission_for_request(&self, slot: &SessionSlot, request_id: &str) -> Result<Option<String>, String> {
        self.sessions.submission_for_request_in(slot, request_id).await
    }

    async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        self.sessions.filed_routine_request(bot_id, request_id).await
    }

    async fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> bool {
        self.sessions.can_retry_routine_request(bot_id, request_id).await
    }

    async fn consume_routine_no_update(&self, slot: &SessionSlot, request_id: &str) -> Result<bool, String> {
        self.sessions.consume_routine_no_update_in(slot, request_id).await
    }
}
