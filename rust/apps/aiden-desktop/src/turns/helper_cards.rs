//! Which approval cards of a chat stay when its turn ends or the person leaves, and the cards of
//! helpers that work in the background (`super::acp::BackgroundCardChange`).

use aiden_chat_orchestration::child_chats::run_core::PendingApprovalSummary;
use aiden_chat_orchestration::interrupted_wait::{
    InterruptedWait, clip_interrupted_wait_summary, interrupted_wait_settled,
};
use aiden_feature_approvals::{ApprovalsState, PendingApproval};
use aiden_generation_core::contracts::{ApprovalDecision, ApprovalOutcome, ApprovalPrompt};
use aiden_json::json;
use aiden_shared::tool_approval_preview::{ToolApprovalPreview, parse_tool_approval_preview};
use aiden_tools::coding::summarize_tool_call;

use super::AgentCommand;
use super::acp::BackgroundCardChange;
use crate::app::{App, owner};

/// The card of an approval prompt.
pub(super) fn pending_card(prompt: &ApprovalPrompt) -> PendingApproval {
    let mut pending = PendingApproval::new(&prompt.approval_id, &prompt.tool_name, prompt.summary.as_ref());
    pending.scopes = prompt.scopes.clone().unwrap_or_default();
    // NOTE R-hooksgoals: the card's structured details (a hook proposal's facts).
    pending.details = prompt.details.clone();
    pending.auto_would_judge = prompt.auto_would_judge;
    pending.preview = prompt.preview.as_ref().or(prompt.details.as_ref()).and_then(parse_tool_approval_preview);
    pending.notes.extend(hook_reason(&prompt.tool_name, prompt.summary.as_str(), pending.preview.as_ref()));
    // `commandReadingForCall(...)`: the command in plain words, as the card shows it.
    pending.reading = aiden_approvals::card_model::parse_command_reading(prompt.reading.as_ref());
    pending
}

/// Why a hook asked, which follows the summary after an empty line. A card that shows the command or
/// the change itself leaves the summary out, so the reason stands under it (main drops it).
fn hook_reason(tool_name: &str, summary: &str, preview: Option<&ToolApprovalPreview>) -> Option<String> {
    let plain = match preview? {
        ToolApprovalPreview::Command { command } => json!({ "command": command.as_str() }),
        ToolApprovalPreview::File { path, .. } => json!({ "path": path.as_str() }),
    };
    let rest = summary
        .strip_prefix(summarize_tool_call(tool_name, &plain).as_str())
        .or_else(|| summary.strip_prefix(tool_name))?;
    rest.strip_prefix("\n\n").filter(|reason| !reason.trim().is_empty()).map(str::to_owned)
}

impl App {
    /// The turn ended: its own cards go. A background helper's card stays while the helper waits.
    pub(super) fn close_turn_approvals(&mut self, chat_id: &str) {
        let helpers = std::sync::Arc::clone(&self.services.acp_approvals);
        let approvals = self.approvals_of(chat_id);
        if approvals.pending.is_none() {
            return;
        }
        approvals.keep_waiting(|card| helpers.outlives_turn(&card.approval_id));
        if approvals.pending.is_none() {
            *approvals = ApprovalsState::default();
        }
    }

    fn follows_phone_run(&self, chat_id: &str) -> bool {
        let stream_id = self.turns.live.get(chat_id).and_then(|live| live.stream_id.as_deref());
        stream_id.is_some_and(|stream_id| self.services.remote.is_phone_stream(stream_id))
    }

    /// A background helper's card opened or closed.
    pub(super) fn apply_background_card(&mut self, chat_id: &str, change: BackgroundCardChange) {
        let turn = self.turns.live.get(chat_id).and_then(|live| live.stream_id.clone());
        match change {
            BackgroundCardChange::Open(prompt) => {
                let asked_at = self.now() as f64;
                self.turns.approval_since.entry(chat_id.to_owned()).or_insert(asked_at);
                if let Some(stream_id) = &turn {
                    let summary = clip_interrupted_wait_summary(prompt.summary.as_ref());
                    let wait_id = prompt.approval_id.clone();
                    let wait = InterruptedWait::Approval { wait_id, asked_at, summary };
                    self.services.interrupted_waits.remember(chat_id, wait);
                    self.services.child_chats.runs.set_approval(
                        chat_id,
                        stream_id,
                        Some(PendingApprovalSummary {
                            tool_name: prompt.tool_name.clone(),
                            summary: prompt.summary.to_string(),
                            expires_at: String::new(),
                        }),
                    );
                } else {
                    // No reply waits on it that a restart could take up again.
                    self.services.interrupted_waits.forget(&prompt.approval_id, None);
                }
                self.approvals_of(chat_id).enqueue(pending_card(&prompt));
            }
            BackgroundCardChange::Closed { approval_id, outcome } => {
                let by_person = matches!(outcome, ApprovalOutcome::Allowed | ApprovalOutcome::Denied);
                if interrupted_wait_settled(by_person, false, self.services.quit.is_committed()) {
                    self.services.interrupted_waits.forget(&approval_id, None);
                }
                let approvals = self.approvals_of(chat_id);
                approvals.withdraw(&approval_id);
                if approvals.pending.is_none() {
                    self.turns.approval_since.remove(chat_id);
                    if let Some(stream_id) = &turn {
                        self.services.child_chats.runs.set_approval(chat_id, stream_id, None);
                    }
                }
            }
        }
        self.sync();
    }

    /// Leaving a chat mid-approval detaches a local renderer-owned prompt (`detachRenderer`):
    /// settles the gate so it cannot be answered from another view and records an `Unavailable`
    /// Inbox row until the person returns to the chat. Remote (paired-phone) approvals stay live.
    pub(crate) fn detach_local_approval_on_leave(&mut self, chat_id: &str, pending: &PendingApproval) -> bool {
        if let Some(existing) = self.turns.approval_owners.get(&pending.approval_id)
            && existing.kind == aiden_generation_core::contracts::GenerationOwnerKind::Remote
        {
            return false;
        }
        // NOTE G-subui: a started chat's turn runs under its lead chat's audience (`chat:<lead>`),
        // not the desktop renderer — leaving the child chat keeps its pending approval live.
        if self.services.child_chats.runs.is_tracked_active_chat(chat_id) {
            return false;
        }
        // A background helper waits on, wherever its chat is; a paired phone answers its own run.
        if self.services.acp_approvals.outlives_turn(&pending.approval_id) || self.follows_phone_run(chat_id) {
            return false;
        }
        // `pendingAttentionRecorder.runDetached(runId)` before the prompts settle: the Inbox keeps
        // the run's waits as Unavailable rows until the chat runs again.
        if let Some(stream_id) = self.turns.live.get(chat_id).and_then(|live| live.stream_id.clone()) {
            self.pending_attention_recorder().run_detached(&stream_id);
        }
        let target_owner = self.turns.approval_owners.remove(&pending.approval_id).unwrap_or_else(owner);
        self.turns.approval_since.remove(chat_id);
        // `detachStream` settles the card synchronously, before a quit can interrupt the run: the
        // saved wait must not survive as a Resume card a crash later offers again.
        self.services.interrupted_waits.forget(&pending.approval_id, None);
        self.services.run_records.resolve_attention(&pending.approval_id);
        crate::dock_badge::record_detached_approval(self, chat_id, pending.summary.clone());
        // A helper's or ACP agent's card is not the gate's: its own wait ends here.
        if self.services.acp_approvals.resolve(&pending.approval_id, ApprovalDecision::Detached) {
            return true;
        }
        if let Some(background) = &self.services.background {
            background.commands.send(AgentCommand::Approve {
                approval_id: pending.approval_id.clone(),
                owner: target_owner,
                // `ApprovalOutcome::Detached`: the model is told the card is unavailable while the
                // response continues in the background, not that the person denied it.
                decision: ApprovalDecision::Detached,
                reply: Box::new(|_| {}),
            });
        }
        true
    }
}
