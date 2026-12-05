//! port-of: renderer/shared/chat-message-contract.test.ts

use aiden_protocol::chat_message_contract::{
    AppendReconciliationFailureKind, append_reconciliation_failure_kind, append_reconciliation_failure_message,
    is_append_reconciliation_required,
};

/// ts: append reconciliation errors survive Electron error wrapping without false positives
#[test]
fn append_reconciliation_errors_survive_electron_error_wrapping_without_false_positives() {
    let current = format!(
        "Error invoking remote method: {}",
        append_reconciliation_failure_message(AppendReconciliationFailureKind::Current)
    );
    assert!(is_append_reconciliation_required(&current));
    let blocked = format!(
        "Error invoking remote method: {}",
        append_reconciliation_failure_message(AppendReconciliationFailureKind::Blocked)
    );
    assert_eq!(append_reconciliation_failure_kind(&blocked), Some(AppendReconciliationFailureKind::Blocked));
    assert_eq!(
        append_reconciliation_failure_kind(
            "Shadowed by configured skill \u{201c}AIDEN_APPEND_RECONCILIATION_REQUIRED\u{201d}."
        ),
        None
    );
    assert!(!is_append_reconciliation_required("ordinary append failure"));
}
