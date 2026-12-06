//! port-of: main/services/rpiv-btw/integration-contract.test.ts

use aiden_agent_core::CancelSignal;
use aiden_extensions::rpiv_btw::BtwOperationRegistry;

/// ts: foreground admission synchronously aborts BTW immediately before claiming the chat
#[test]
fn foreground_admission_synchronously_aborts_btw_immediately_before_claiming_the_chat() {
    let registry = BtwOperationRegistry::new(2);
    let signal = CancelSignal::new();
    let reservation = registry.reserve("chat-a", "req-1", "doc-1", signal.clone()).expect("reserve slot");
    // Synchronous (non-async) foreground admission aborts BTW immediately before claiming the chat.
    assert!(registry.abort_for_foreground("chat-a"));
    assert!(signal.is_cancelled());
    reservation.release();
}
