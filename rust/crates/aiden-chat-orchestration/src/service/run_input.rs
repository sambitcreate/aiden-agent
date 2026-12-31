//! `RunInput`: a steer or a queued follow-up for a live turn.

use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::QueueReceipt as RuntimeQueueReceipt;
use aiden_generation_core::contracts::{AgentCommandError, GenerationOwner, RunInputMode};
use aiden_json::JsString;

use super::{GenerationService, INPUT_REFUSED, lock};
use crate::admission::{ChatRunInputAdmissionRequest, ChatRunInputMode};

/// How long a phone's input waits for its run to begin. A phone gives its request 30 seconds.
pub const RUN_START_WAIT: Duration = Duration::from_secs(20);
/// How often that is looked at.
const START_POLL: Duration = Duration::from_millis(25);

/// The place of input in the line for its run: the next one goes in when it is dropped.
pub type InputTurn = tokio::sync::OwnedMutexGuard<()>;

/// Whether a run takes a phone's input ([`GenerationService::wait_for_run_start`]).
#[derive(Debug)]
pub enum RunInputStart {
    /// It does, or it is over and says so itself. Input that is sent holds its place meanwhile.
    Asked(Option<InputTurn>),
    /// It is still starting. Nothing may be answered for the input: a refusal is kept for its request,
    /// and the same words would get it again.
    StillStarting,
}

impl GenerationService {
    /// Waits until `stream_id` takes input, when it is still starting: its folder is being
    /// recorded, its hooks run or its context is being compacted. Until then it answers
    /// `run_not_active`, which reads as "already finished" on a phone. The window has
    /// `admitRunInputOnceStarted` for this. What comes while earlier input still waits, or is being
    /// saved, goes in after it. Waits `at_most` that long, and not at all for a run that was stopped or
    /// is over.
    pub async fn wait_for_run_start(&self, stream_id: &str, at_most: Duration) -> RunInputStart {
        let Some(line) = self.input_line(stream_id) else { return RunInputStart::Asked(None) };
        let deadline = tokio::time::Instant::now() + at_most;
        let turn = tokio::time::timeout_at(deadline, line.lock_owned()).await.ok();
        while self.is_run_starting(stream_id) {
            if tokio::time::Instant::now() >= deadline {
                return RunInputStart::StillStarting;
            }
            tokio::time::sleep(START_POLL).await;
        }
        RunInputStart::Asked(turn)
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
