//! Linked work as the Bot's own sessions run it.

use std::sync::Arc;

use aiden_bot_runtime::bot_linked_work::LinkedWorkEvidenceKind;
use aiden_bot_runtime::bot_session_service::BotSessionService;
use aiden_bots::open_work::stop::{
    BotLinkedInput, BotLinkedWorkEvidence, BotLinkedWorkExecutionPort, BotLinkedWorkInspection,
    BotLinkedWorkStopOutcome,
};

use crate::quit::LateSlot;

/// Linked work runs in the Bot's own sessions, which open after the open-work service is built.
pub(super) struct DesktopLinkedWorkExecution {
    pub(super) sessions: Arc<LateSlot<BotSessionService>>,
}

impl DesktopLinkedWorkExecution {
    fn sessions(&self) -> Result<BotSessionService, String> {
        self.sessions.get().ok_or_else(|| "Bot conversations are still starting. Try again.".to_owned())
    }
}

impl BotLinkedWorkExecutionPort for DesktopLinkedWorkExecution {
    fn inspect(&self, bot_id: &str, input: BotLinkedInput<'_>) -> Result<BotLinkedWorkInspection, String> {
        let sessions = self.sessions()?;
        super::peers::run_sync(async move { sessions.inspect_linked_work(bot_id, input).await })
    }

    fn stop(
        &self,
        bot_id: &str,
        input: BotLinkedInput<'_>,
        _intent_id: Option<&str>,
    ) -> Result<BotLinkedWorkStopOutcome, String> {
        let sessions = self.sessions()?;
        super::peers::run_sync(async move { sessions.stop_linked_work(bot_id, input).await })
    }

    fn evidence(
        &self,
        bot_id: &str,
        input: BotLinkedInput<'_>,
        kind: &str,
    ) -> Result<Option<BotLinkedWorkEvidence>, String> {
        let kind = match kind {
            "source" => LinkedWorkEvidenceKind::Source,
            "result" => LinkedWorkEvidenceKind::Result,
            _ => return Err("Unknown evidence.".to_owned()),
        };
        let sessions = self.sessions()?;
        super::peers::run_sync(async move { sessions.read_linked_work_evidence(bot_id, input, kind).await })
    }
}
