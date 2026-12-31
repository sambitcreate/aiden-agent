//! `POST /streams/{id}/inputs` over a host's chat orchestration: a phone's steer or queued
//! follow-up is admitted by the same `GenerationService::admit_run_input` the host's own composer
//! uses. Shared by `aiden serve` and the desktop Remote host.

use std::sync::Arc;

use aiden_chat_orchestration::service::{RUN_START_WAIT, RunInputStart as Start};
use aiden_chat_orchestration::{
    ChatRunInputAdmissionRequest, ChatRunInputAdmissionResult, ChatRunInputMode, GenerationService, RunInputQueue,
    RunInputRejectionReason,
};
use aiden_remote_host::HostError;
use aiden_remote_host::streams::{InputAdmission, StreamInput, SubmitInput};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{RunInputMode, StreamInputQueue, StreamInputRejection};

/// The host's started generation service, once it exists.
pub type ServiceSource = Arc<dyn Fn() -> Option<GenerationService> + Send + Sync>;

/// Waits until a starting run takes input and keeps the input's place in the line meanwhile.
pub type RunInputStart = Arc<dyn Fn(&str) -> BoxFut<'static, Start> + Send + Sync>;

/// `RouterExtensions::run_input_start` over the host's generation service.
pub fn run_input_start(service: ServiceSource) -> RunInputStart {
    Arc::new(move |stream_id: &str| {
        let (service, stream_id) = (service(), stream_id.to_owned());
        Box::pin(async move {
            match service {
                Some(service) => service.wait_for_run_start(&stream_id, RUN_START_WAIT).await,
                None => Start::Asked(None),
            }
        })
    })
}

/// Admits a phone's steer or queued follow-up through the chat orchestration; a host that has
/// not started its generation service yet answers `run_not_active`.
pub async fn admit_stream_input(
    service: Option<GenerationService>,
    input: &StreamInput,
) -> Result<ChatRunInputAdmissionResult, aiden_chat_orchestration::RunInputAdmissionError> {
    let Some(service) = service else {
        return Ok(ChatRunInputAdmissionResult {
            admitted: false,
            queue: None,
            reason: Some(RunInputRejectionReason::RunNotActive),
            committed: false,
            message_id: None,
        });
    };
    let mode = match input.mode {
        RunInputMode::Steer => ChatRunInputMode::Steer,
        RunInputMode::Queue => ChatRunInputMode::Queue,
    };
    let mut request = ChatRunInputAdmissionRequest::new(&input.stream_id, mode, &input.text);
    request.chat_id = Some(input.chat_id.clone());
    request.owner_document_id = Some(input.owner_document_id.clone());
    request.from_lead_chat = input.from_lead_chat;
    service.admit_run_input(request).await
}

/// Maps an admission onto the Remote stream's receipt shape.
pub fn input_admission(result: ChatRunInputAdmissionResult) -> InputAdmission {
    InputAdmission {
        admitted: result.admitted,
        queue: result.queue.map(|queue| match queue {
            RunInputQueue::Steer => StreamInputQueue::Steer,
            RunInputQueue::FollowUp => StreamInputQueue::FollowUp,
        }),
        reason: result.reason.map(|reason| match reason {
            RunInputRejectionReason::RunNotActive => StreamInputRejection::RunNotActive,
            RunInputRejectionReason::Cancelled => StreamInputRejection::Cancelled,
            RunInputRejectionReason::Capacity => StreamInputRejection::Capacity,
            RunInputRejectionReason::Invalid => StreamInputRejection::Invalid,
        }),
        committed: result.committed,
        message_id: result.message_id,
    }
}

/// `StreamOptions::submit_input` over the host's generation service.
pub fn submit_input(service: ServiceSource) -> SubmitInput {
    Arc::new(move |input: StreamInput| {
        let service = service();
        Box::pin(async move {
            let result = admit_stream_input(service, &input)
                .await
                .map_err(|_| HostError::msg("The stream input outcome is unknown."))?;
            Ok(input_admission(result))
        })
    })
}
