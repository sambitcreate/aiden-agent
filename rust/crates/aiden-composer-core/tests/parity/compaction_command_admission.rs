//! port-of: renderer/lib/compaction-command-admission.test.ts

use aiden_composer_core::compaction_command::claim_compaction_command;

/// ts: compaction admission is synchronously single-flight and rejects a restored hold
#[test]
fn compaction_admission_is_synchronously_single_flight_and_rejects_a_restored_hold() {
    let mut busy_ref = false;

    assert!(claim_compaction_command(&mut busy_ref, false, false));
    // A second activation in the same React render still sees the claimed ref.
    assert!(!claim_compaction_command(&mut busy_ref, false, false));
    assert!(busy_ref);

    busy_ref = false;
    assert!(!claim_compaction_command(&mut busy_ref, false, true));
    assert!(!busy_ref);
}
