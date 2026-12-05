//! `renderer/shared/chat-message-contract.ts`: message and selector size limits, and the append
//! reconciliation failure messages.

/// `MAX_CHAT_MESSAGE_CONTENT_BYTES`.
pub const MAX_CHAT_MESSAGE_CONTENT_BYTES: usize = 1024 * 1024;
/// `MAX_CHAT_ID_CHARS`.
pub const MAX_CHAT_ID_CHARS: usize = 256;
/// `MAX_CHAT_ID_BYTES`.
pub const MAX_CHAT_ID_BYTES: usize = 1024;
/// `MAX_WORKSPACE_ID_CHARS`.
pub const MAX_WORKSPACE_ID_CHARS: usize = 256;
/// `MAX_WORKSPACE_ID_BYTES`.
pub const MAX_WORKSPACE_ID_BYTES: usize = 1024;
/// `MAX_PROVIDER_ID_CHARS`.
pub const MAX_PROVIDER_ID_CHARS: usize = 256;
/// `MAX_PROVIDER_ID_BYTES`.
pub const MAX_PROVIDER_ID_BYTES: usize = 1024;
/// `MAX_MODEL_ID_CHARS`.
pub const MAX_MODEL_ID_CHARS: usize = 512;
/// `MAX_MODEL_ID_BYTES`.
pub const MAX_MODEL_ID_BYTES: usize = 2048;

/// `APPEND_RECONCILIATION_REQUIRED`.
pub const APPEND_RECONCILIATION_REQUIRED: &str = "AIDEN_APPEND_RECONCILIATION_REQUIRED";
/// `APPEND_RECONCILIATION_BLOCKED`.
pub const APPEND_RECONCILIATION_BLOCKED: &str = "AIDEN_APPEND_RECONCILIATION_BLOCKED";

const REQUIRED_MESSAGE: &str =
    "AIDEN_APPEND_RECONCILIATION_REQUIRED: Message save status is unknown. Reload Aiden before sending again.";
const BLOCKED_MESSAGE: &str =
    "AIDEN_APPEND_RECONCILIATION_BLOCKED: Reload Aiden before creating or sending another message.";

/// `AppendReconciliationFailureKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendReconciliationFailureKind {
    /// `"current"`: this append's outcome is unknown.
    Current,
    /// `"blocked"`: an earlier unknown append blocks new messages.
    Blocked,
}

/// `appendReconciliationFailureMessage`.
pub fn append_reconciliation_failure_message(kind: AppendReconciliationFailureKind) -> &'static str {
    match kind {
        AppendReconciliationFailureKind::Current => REQUIRED_MESSAGE,
        AppendReconciliationFailureKind::Blocked => BLOCKED_MESSAGE,
    }
}

/// `appendReconciliationFailureKind`, given the error's message. A suffix match, so the kind
/// survives a wrapper prefix such as an IPC layer's "Error invoking remote method: ".
pub fn append_reconciliation_failure_kind(message: &str) -> Option<AppendReconciliationFailureKind> {
    if message.ends_with(REQUIRED_MESSAGE) {
        Some(AppendReconciliationFailureKind::Current)
    } else if message.ends_with(BLOCKED_MESSAGE) {
        Some(AppendReconciliationFailureKind::Blocked)
    } else {
        None
    }
}

/// `isAppendReconciliationRequired`.
pub fn is_append_reconciliation_required(message: &str) -> bool {
    append_reconciliation_failure_kind(message).is_some()
}
