//! What Bot routines need of the Bots' sessions.

use aiden_bot_runtime::bot_session_service::{
    BotReplyOutcome, BotSendInput, BotSendResult, BotSessionFailure, BotSessionService,
    BotSessionState as RuntimeSessionState,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::scheduled_routines::BotRoutineFiled;
use async_trait::async_trait;

/// Async session boundary the Bot routine executor talks to. Production wraps the real
/// [`BotSessionService`]; tests can substitute a scripted session without a model runtime.
#[async_trait]
pub trait DesktopRoutineSessionPort: Send + Sync {
    /// Waits for what a claim for `bot_id` reads. `stop` ends the wait.
    async fn prepare_claim(
        &self,
        _bot_id: &str,
        _connector_server_id: Option<String>,
        _stop: BotSignal,
    ) -> Result<(), BotSessionFailure> {
        Ok(())
    }
    async fn routine_state(&self, bot_id: &str) -> Result<RuntimeSessionState, String>;
    async fn try_send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, BotSessionFailure>;
    async fn reply_outcome(
        &self,
        bot_id: &str,
        submission_id: &str,
        signal: BotSignal,
    ) -> Result<BotReplyOutcome, String>;
    async fn mark_silent(&self, bot_id: &str, submission_id: &str) -> Result<(), String>;
    async fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Result<Option<String>, String>;
    async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String>;
    async fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> bool;
    async fn consume_routine_no_update(&self, _bot_id: &str, _request_id: &str) -> Result<bool, String> {
        Ok(false)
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
        bot_id: &str,
        connector_server_id: Option<String>,
        stop: BotSignal,
    ) -> Result<(), BotSessionFailure> {
        self.sessions.prepare_claim(bot_id, connector_server_id, stop).await
    }

    async fn routine_state(&self, bot_id: &str) -> Result<RuntimeSessionState, String> {
        self.sessions.routine_state(bot_id).await
    }

    async fn try_send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, BotSessionFailure> {
        self.sessions.try_send(bot_id, input).await
    }

    async fn reply_outcome(
        &self,
        bot_id: &str,
        submission_id: &str,
        signal: BotSignal,
    ) -> Result<BotReplyOutcome, String> {
        self.sessions.reply_outcome(bot_id, submission_id, signal).await
    }

    async fn mark_silent(&self, bot_id: &str, submission_id: &str) -> Result<(), String> {
        self.sessions.mark_silent(bot_id, submission_id).await
    }

    async fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Result<Option<String>, String> {
        self.sessions.submission_for_request(bot_id, request_id).await
    }

    async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        self.sessions.filed_routine_request(bot_id, request_id).await
    }

    async fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> bool {
        self.sessions.can_retry_routine_request(bot_id, request_id).await
    }

    async fn consume_routine_no_update(&self, bot_id: &str, request_id: &str) -> Result<bool, String> {
        self.sessions.consume_routine_no_update(bot_id, request_id).await
    }
}
