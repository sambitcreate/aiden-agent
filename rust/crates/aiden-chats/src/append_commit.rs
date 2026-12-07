//! `main/services/chat-append-commit.ts`: reconcile a store error against the exact
//! main-minted message identity. Atomic payload installation can succeed before a later
//! directory/index durability step reports failure; in that case the transaction-aware read
//! repairs metadata and the renderer must observe a committed send, not a retryable draft.

use aiden_json::{Object, Value};
use aiden_protocol::chat_message_contract::{
    AppendReconciliationFailureKind, append_reconciliation_failure_message, is_append_reconciliation_required,
};

use crate::store::ChatStoreError;

/// `APPEND_RECONCILIATION_REQUIRED`.
pub use aiden_protocol::chat_message_contract::APPEND_RECONCILIATION_REQUIRED;

/// `appendReconciliationFailureMessage("current")`.
pub fn append_reconciliation_required_message() -> &'static str {
    append_reconciliation_failure_message(AppendReconciliationFailureKind::Current)
}

/// `isAppendReconciliationRequiredError(error)`.
pub fn is_append_reconciliation_required_error(error: &ChatStoreError) -> bool {
    is_append_reconciliation_required(&error.to_string())
}

fn required() -> ChatStoreError {
    ChatStoreError::Refused(append_reconciliation_required_message().to_owned())
}

fn message_installed(chat: &Object, message_id: &str) -> bool {
    chat.get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| messages.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(message_id)))
}

/// `appendChatMessageWithReconciliation(input)`.
///
/// The append is attempted once. When it fails, `recover` reads the chat through the
/// transaction-aware path; if the exact message landed the committed chat is returned, otherwise
/// the original error stands. A recovery that cannot read the chat is indeterminate and becomes
/// [`ChatStoreError::Refused`] carrying [`APPEND_RECONCILIATION_REQUIRED`].
pub fn append_chat_message_with_reconciliation<A, R>(
    message_id: &str,
    append: A,
    recover: R,
) -> std::result::Result<Object, ChatStoreError>
where
    A: FnOnce() -> std::result::Result<Object, ChatStoreError>,
    R: FnOnce() -> std::result::Result<Option<Object>, ChatStoreError>,
{
    match append() {
        Ok(chat) => Ok(chat),
        Err(append_error) => {
            let recovered = recover().map_err(|_| required())?;
            match recovered {
                Some(chat) if message_installed(&chat, message_id) => Ok(chat),
                _ => Err(append_error),
            }
        }
    }
}
