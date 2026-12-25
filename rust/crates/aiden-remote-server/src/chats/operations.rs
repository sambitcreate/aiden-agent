//! The chat service's recorded requests (`executeIdempotent`): a repeated create, send, move, fork
//! or worktree replays its answer, also after a restart when the host shares its saved ledger.

use std::future::Future;

use aiden_json::{Object, Value};
use aiden_remote_host::operations::{
    ActionError, DurableOwner, IdempotencyLedger, LedgerError, OperationLedger, OperationScope, execute_durable,
};
use aiden_remote_host::{HostError, HostResult, ServiceError};

use super::ChatService;

const NOT_PREPARED: &str = "Aiden could not prepare this chat request.";
const UNRECORDED: &str = "The chat request may have completed, but its outcome could not be recorded.";

/// The requests of one process: a host that keeps no ledger file.
pub(super) fn unsaved_requests(ledger: IdempotencyLedger) -> DurableOwner {
    DurableOwner::new(ledger, None, NOT_PREPARED, UNRECORDED)
}

fn ledger_error(error: LedgerError) -> HostError {
    match error {
        LedgerError::Action(error) => error,
        LedgerError::Contract(code) | LedgerError::Replayed(code) => ServiceError::new(
            code.error_code(),
            "This chat request cannot be safely repeated.",
            if code == aiden_remote_host::operations::ContractCode::IdempotencyCapacity { 429 } else { 409 },
        )
        .into(),
    }
}

/// `isAppendReconciliationRequiredError`: the store could not tell whether the message landed.
pub(super) fn append_outcome_unknown(error: &HostError) -> bool {
    aiden_protocol::chat_message_contract::is_append_reconciliation_required(&error.to_string())
}

/// `isChatCreateReconciliationRequiredError`: the chat may be there although its create failed.
pub(super) fn create_outcome_unknown(error: &HostError) -> bool {
    let unreconciled = aiden_chats::store::ChatStoreError::ReconciliationRequired { chat_id: String::new() };
    matches!(error, HostError::Message(message) if *message == unreconciled.to_string())
}

impl ChatService {
    /// Keeps handled requests in the host's saved ledger (`options.idempotency`,
    /// `options.persistIdempotency`), so a retry after a restart replays instead of running again.
    #[must_use]
    pub fn with_operations(mut self, operations: &OperationLedger) -> Self {
        self.idempotency = operations.owner(NOT_PREPARED, UNRECORDED);
        self
    }

    pub(super) async fn execute(
        &self,
        scope: OperationScope,
        input: Value,
        action: impl Future<Output = Result<Value, ActionError>>,
    ) -> HostResult<Value> {
        execute_durable(&self.idempotency, &scope, &input, action).await.map_err(ledger_error)
    }

    /// `appendChatMessageWithReconciliation`: a failed append whose message is in the chat after
    /// all is a sent message.
    pub(super) fn reconciled_append(
        &self,
        chat_id: &str,
        message_id: &str,
        appended: HostResult<Object>,
    ) -> HostResult<Object> {
        let Err(error) = appended else { return appended };
        let required = || HostError::msg(aiden_chats::append_commit::append_reconciliation_required_message());
        let current = self.deps.store.get(chat_id).map_err(|_| required())?;
        let landed = |chat: &Object| {
            chat.get("messages").and_then(Value::as_array).is_some_and(|messages| {
                messages.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(message_id))
            })
        };
        current.filter(landed).ok_or(error)
    }
}
