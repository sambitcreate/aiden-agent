//! port-of: renderer/lib/workspace-menu.test.ts
//!
//! The case that needs the host's clone id validation; the rest are in the composer's suite.

use aiden_feature_composer::workspace_menu::new_clone_id;
use aiden_remote_host::workspace_intake::workspace_clone_id;

/// ts: clone ids pass main's routing validation and differ per clone
#[test]
fn clone_ids_pass_mains_routing_validation_and_differ_per_clone() {
    let fresh = || new_clone_id(&aiden_core::IdSource::uuid(&aiden_core::RandomIds));
    let (first, second) = (fresh(), fresh());
    assert_eq!(workspace_clone_id(Some(&first)), Ok(first.clone()));
    assert_ne!(first, second);
    // A random source with hyphens or odd characters still yields a valid id.
    assert_eq!(workspace_clone_id(Some(&new_clone_id("a-b-c-d-e-f-g-h"))), Ok("clone_abcdefgh".to_owned()));
}
