//! port-of: main/services/subagents/eligibility-harness.test.ts
use aiden_subagents::eligibility::{SubagentEligibilityInput, subagents_allowed_for_generation};

/// ts: agent-backed providers never delegate to Aiden subagents
#[test]
fn agent_backed_providers_never_delegate_to_aiden_subagents() {
    let base = SubagentEligibilityInput {
        assistant_mode: false,
        allow_subagents: true,
        usage_source: Some("chat"),
        workspace_id: Some("w"),
        folder_path: Some("/w"),
        permission: "ask",
        excluded_tool_names: None,
        provider_id: Some("openai"),
    };
    assert!(subagents_allowed_for_generation(&base));
    let mut ag = base;
    ag.provider_id = Some("antigravity");
    assert!(!subagents_allowed_for_generation(&ag));
}
