//! `RunInput`: a steer or a queued follow-up for a live turn.

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::QueueReceipt as RuntimeQueueReceipt;
use aiden_generation_core::contracts::{AgentCommandError, GenerationOwner, RunInputMode};
use aiden_json::JsString;

use super::{GenerationService, INPUT_REFUSED, lock};
use crate::admission::{ChatRunInputAdmissionRequest, ChatRunInputMode};

impl GenerationService {
    /// Handles one [`AgentCommand::RunInput`](aiden_generation_core::contracts::AgentCommand::RunInput).
    /// A turn that is still being prepared takes none (`run_not_active`).
    pub(super) fn handle_run_input(
        &self,
        stream_id: String,
        owner: GenerationOwner,
        mode: RunInputMode,
        text: JsString,
        reply: Box<dyn FnOnce(Result<(), AgentCommandError>) + Send>,
    ) {
        if let Some(admission) = lock(&self.0.admission).clone() {
            let live_owner = lock(&self.0.live).get(&stream_id).map(|entry| entry.owner.clone());
            if let Some(expected_owner) = live_owner
                && expected_owner != owner
            {
                reply(Err(AgentCommandError::NotOwner));
                return;
            }
            let req = ChatRunInputAdmissionRequest {
                mode: match mode {
                    RunInputMode::Steer => ChatRunInputMode::Steer,
                    RunInputMode::FollowUp => ChatRunInputMode::Queue,
                },
                owner_document_id: Some(owner.id),
                ..ChatRunInputAdmissionRequest::new(stream_id, ChatRunInputMode::Steer, String::from(text))
            };
            tokio::spawn(async move {
                let outcome = match admission.admit(req).await {
                    Ok(res) if res.admitted => Ok(()),
                    Ok(_) => Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned())),
                    Err(err) => Err(AgentCommandError::Failed(err.to_string())),
                };
                reply(outcome);
            });
        } else {
            reply(self.run_input(&stream_id, &owner, mode, text));
        }
    }

    fn run_input(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        mode: RunInputMode,
        text: JsString,
    ) -> Result<(), AgentCommandError> {
        let entry = {
            let live = lock(&self.0.live);
            let Some(entry) = live.get(stream_id) else {
                return Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned()));
            };
            if &entry.owner != owner {
                return Err(AgentCommandError::NotOwner);
            }
            entry.clone()
        };
        let message = AgentMessage::user_text(String::from(text), self.0.deps.clock.now_ms() as f64);
        let receipt = match mode {
            RunInputMode::Steer => entry.harness.queue_steer(message),
            RunInputMode::FollowUp => entry.harness.queue_follow_up(message),
        };
        match receipt {
            RuntimeQueueReceipt::Accepted(_) => {
                entry.take_back.input_committed();
                if mode == RunInputMode::Steer {
                    entry.steered();
                }
                Ok(())
            }
            RuntimeQueueReceipt::Rejected(_) => Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned())),
        }
    }
}
