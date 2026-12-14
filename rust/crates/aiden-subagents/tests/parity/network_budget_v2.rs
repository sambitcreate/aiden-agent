//! port-of: main/services/subagents/network-budget-v2.test.ts
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::network_budget_v2::SubagentNetworkBudgetV2;
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};

fn authority(max_network_operations: u32) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-network".to_owned(),
        tree_root_id: "tree-network".to_owned(),
        run_id: "run-network".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-network".to_owned(),
        chat_id: "chat-network".to_owned(),
        workspace_id: "workspace-network".to_owned(),
        workspace_revision: "workspace-revision".to_owned(),
        owner_document_id: "document-network".to_owned(),
        provider_fingerprint: "provider-network".to_owned(),
        model_fingerprint: "model-network".to_owned(),
        context_revision: "context-network".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "medium".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: true,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 1_000,
            max_turns: 1,
            max_tool_calls: 3,
            max_output_chars: 1_000,
            max_tokens: 1_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations,
        },
        expires_at: 2_000,
    })
    .expect("valid authority")
}

/// ts: web and MCP consumers share one exact per-authority ceiling
#[test]
fn web_and_mcp_consumers_share_one_exact_per_authority_ceiling() {
    let mut budget = SubagentNetworkBudgetV2::new();
    let granted = authority(2);
    budget.consume(&granted).expect("web");
    budget.consume(&granted).expect("mcp");
    assert_eq!(budget.used(&granted), 2);
    assert!(budget.consume(&granted).unwrap_err().contains("budget exhausted"));
    assert!(budget.consume(&granted).unwrap_err().contains("budget exhausted"));
    assert!(budget.release(&granted));
    assert_eq!(budget.used(&granted), 0);
}

/// ts: revision drift and background authority fail closed
#[test]
fn revision_drift_and_background_authority_fail_closed() {
    let mut budget = SubagentNetworkBudgetV2::new();
    let granted = authority(2);
    budget.consume(&granted).expect("first");

    let mut drifted = granted.clone();
    drifted.expires_at = 3_000;
    assert!(budget.consume(&drifted).unwrap_err().contains("authority changed"));

    let bg = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-background".to_owned(),
        tree_root_id: granted.tree_root_id.clone(),
        run_id: "run-background".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: granted.generation_id.clone(),
        chat_id: granted.chat_id.clone(),
        workspace_id: granted.workspace_id.clone(),
        workspace_revision: granted.workspace_revision.clone(),
        owner_document_id: granted.owner_document_id.clone(),
        provider_fingerprint: granted.provider_fingerprint.clone(),
        model_fingerprint: granted.model_fingerprint.clone(),
        context_revision: granted.context_revision.clone(),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "medium".to_owned(),
        capabilities: granted.capabilities.clone(),
        budgets: granted.budgets.clone(),
        expires_at: 2_000,
    })
    .expect("bg authority");
    assert!(budget.consume(&bg).unwrap_err().contains("foreground-only"));
}
