//! `RunInput`: a steer or a queued follow-up for a live turn.

use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::QueueReceipt as RuntimeQueueReceipt;
use aiden_generation_core::contracts::{AgentCommandError, GenerationOwner, RunInputMode};
use aiden_json::JsString;

use super::{GenerationService, INPUT_REFUSED, lock};
use crate::admission::{ChatRunInputAdmissionRequest, ChatRunInputMode};

/// How long input waits for its run to begin. A phone gives its request 30 seconds.
const START_WAIT: Duration = Duration::from_secs(20);
/// How often that is looked at.
const START_POLL: Duration = Duration::from_millis(25);

/// The place of input that waited for its run to begin: the next one goes in when it is dropped.
pub type InputTurn = tokio::sync::OwnedMutexGuard<()>;

impl GenerationService {
    /// Waits until `stream_id` takes input, when it is still starting: its folder is being
    /// recorded, its hooks run or its context is being compacted. Until then it answers
    /// `run_not_active`, which reads as "already finished" on a phone, and the phone's next try with
    /// the same words gets the recorded answer again. The window has `admitRunInputOnceStarted` for
    /// this. Returns at once for a run that takes input, was stopped or is over.
    pub async fn wait_for_run_start(&self, stream_id: &str) -> Option<InputTurn> {
        let line = self.input_line(stream_id)?;
        let begun = async {
            let turn = line.lock_owned().await;
            while self.input_line(stream_id).is_some() {
                tokio::time::sleep(START_POLL).await;
            }
            turn
        };
        tokio::time::timeout(START_WAIT, begun).await.ok()
    }

    /// Handles one [`AgentCommand::RunInput`](aiden_generation_core::contracts::AgentCommand::RunInput).
    /// A turn that is still being prepared takes none (`run_not_active`), see
    /// [`Self::wait_for_run_start`].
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
