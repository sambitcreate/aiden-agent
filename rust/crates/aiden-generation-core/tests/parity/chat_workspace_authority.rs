//! port-of: main/services/chat-workspace-authority.test.ts

use aiden_generation_core::thinking_reconcile::persisted_chat_workspace_id;
use aiden_generation_core::workspace_authority::{
    authoritative_chat_generation_mode, authoritative_chat_workspace_id, persisted_chat_references_subagent_run,
};
use aiden_json::json;

/// ts: persisted chat workspace ownership is authoritative over renderer input
#[test]
fn persisted_workspace_ownership_is_authoritative() {
    assert_eq!(authoritative_chat_workspace_id(Some("workspace-a"), Some("workspace-a")), Ok("workspace-a"));
    for requested in [Some("workspace-b"), None] {
        let refused = authoritative_chat_workspace_id(Some("workspace-a"), requested).unwrap_err();
        assert!(refused.contains("different workspace"));
    }
}

/// ts: legacy and omitted chat workspace ids normalize to the default workspace
#[test]
fn omitted_workspace_ids_are_the_default_workspace() {
    assert_eq!(persisted_chat_workspace_id(None), "default");
    assert_eq!(authoritative_chat_workspace_id(None, None), Ok("default"));
    assert_eq!(authoritative_chat_workspace_id(None, Some("default")), Ok("default"));
    assert!(authoritative_chat_workspace_id(None, Some("workspace-b")).unwrap_err().contains("different workspace"));
}

/// ts: persisted chat identity is authoritative for attended Assistant mode
#[test]
fn persisted_identity_is_authoritative_for_assistant_mode() {
    let mode = authoritative_chat_generation_mode;
    assert_eq!(mode(Some("assistant"), None), Ok(Some("assistant")));
    assert_eq!(mode(Some("assistant"), Some("assistant")), Ok(Some("assistant")));
    assert_eq!(mode(Some("workspace-a"), None), Ok(None));
    assert!(mode(Some("workspace-a"), Some("assistant")).unwrap_err().contains("not an Aiden Assistant chat"));
    for background in ["assistant-unattended", "assistant-automation"] {
        assert_eq!(mode(Some("workspace-a"), Some(background)), Ok(Some(background)));
    }
}

/// ts: historical subagent reads require an exact persisted assistant-message reference
#[test]
fn historical_subagent_reads_require_an_exact_reference() {
    let subagents = json!({"version": 1, "generationId": "generation-1", "runIds": ["run-1", "run-2"]});
    let exact = [json!({"role": "assistant", "subagents": subagents.clone()})];
    assert!(persisted_chat_references_subagent_run(&exact, "run-1", "generation-1"));
    assert!(!persisted_chat_references_subagent_run(&[], "run-1", "generation-1"));
    assert!(!persisted_chat_references_subagent_run(&exact, "run-orphan", "generation-1"));
    assert!(!persisted_chat_references_subagent_run(&exact, "run-1", "generation-other"));
    let system = [json!({"role": "system", "subagents": subagents})];
    assert!(!persisted_chat_references_subagent_run(&system, "run-1", "generation-1"));
}
