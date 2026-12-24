//! Linked work as the Bot's own session runs it.

use std::sync::Arc;

use aiden_bot_runtime::bot_linked_work::LinkedWorkEvidenceKind;
use aiden_bot_runtime::bot_session_service::BotSessionService;
use aiden_bots::open_work::stop::{
    BotLinkedWorkEvidence, BotLinkedWorkExecutionPort, BotLinkedWorkInspection, BotLinkedWorkStopOutcome,
};

use crate::quit::LateSlot;

/// Linked work runs in the Bot's own session, which opens after the open-work service is built.
pub(super) struct DesktopLinkedWorkExecution {
    pub(super) sessions: Arc<LateSlot<BotSessionService>>,
}

impl DesktopLinkedWorkExecution {
    fn sessions(&self) -> Result<BotSessionService, String> {
        self.sessions.get().ok_or_else(|| "Bot conversations are still starting. Try again.".to_owned())
    }
}

impl BotLinkedWorkExecutionPort for DesktopLinkedWorkExecution {
    fn inspect(&self, bot_id: &str, submission_id: &str) -> Result<BotLinkedWorkInspection, String> {
        let sessions = self.sessions()?;
        super::peers::run_sync(async move { sessions.inspect_linked_work(bot_id, submission_id).await })
    }

    fn stop(
        &self,
        bot_id: &str,
        submission_id: &str,
        _intent_id: Option<&str>,
    ) -> Result<BotLinkedWorkStopOutcome, String> {
        let sessions = self.sessions()?;
        super::peers::run_sync(async move { sessions.stop_linked_work(bot_id, submission_id).await })
    }

    fn evidence(&self, bot_id: &str, submission_id: &str, kind: &str) -> Result<Option<BotLinkedWorkEvidence>, String> {
        let kind = match kind {
            "source" => LinkedWorkEvidenceKind::Source,
            "result" => LinkedWorkEvidenceKind::Result,
            _ => return Err("Unknown evidence.".to_owned()),
        };
        let sessions = self.sessions()?;
        super::peers::run_sync(async move { sessions.read_linked_work_evidence(bot_id, submission_id, kind).await })
    }
}
