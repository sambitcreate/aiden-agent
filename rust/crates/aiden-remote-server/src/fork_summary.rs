//! The Remote fork-summary actions (`POST /chats/:id/fork-summary/:action`) over the shared
//! [`ForkSummaryService`]: both hosts pass `Some(Arc::new(service.clone()))` as
//! [`ForkDeps::summaries`](crate::chats::ForkDeps::summaries).

use aiden_chat_orchestration::fork_summary::{ForkSummaryActionError, ForkSummaryService};
use aiden_json::Object;
use aiden_remote_host::HostError;

use crate::chats::{ForkSummaryActions, ForkSummaryFailure};

fn failure(error: ForkSummaryActionError) -> ForkSummaryFailure {
    match error {
        ForkSummaryActionError::State(state) => ForkSummaryFailure::State(state.0),
        ForkSummaryActionError::Store(message) => ForkSummaryFailure::Other(HostError::msg(message)),
    }
}

impl ForkSummaryActions for ForkSummaryService {
    fn retry(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        ForkSummaryService::retry(self, chat_id).map_err(failure)
    }

    fn skip(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        ForkSummaryService::skip(self, chat_id).map_err(failure)
    }

    fn cancel(&self, chat_id: &str) -> bool {
        ForkSummaryService::cancel(self, chat_id)
    }
}
