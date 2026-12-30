//! A background helper as its store keeps it.

use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::AcceptBackgroundRunInput;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
};

fn authority(run_id: &str, chat_id: &str) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-1".to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: "w1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "1:1:doc".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 600_000,
            max_turns: 24,
            max_tool_calls: 24,
            max_output_chars: 24_000,
            max_tokens: 200_000,
            max_launches: 8,
            max_depth: 2,
            max_active: 4,
            max_queued: 32,
            max_network_operations: 16,
        },
        expires_at: 99_000_000_000_000,
    })
    .unwrap()
}

pub(super) fn helper_run(run_id: &str, chat_id: &str) -> AcceptBackgroundRunInput {
    let group_id = format!("group-{chat_id}");
    let snapshot = SubagentRunSnapshotV2 {
        version: 2,
        run_id: run_id.to_owned(),
        group_id: group_id.clone(),
        generation_id: "gen-1".to_owned(),
        child_id: format!("child-{run_id}"),
        chat_id: chat_id.to_owned(),
        workspace_id: "w1".to_owned(),
        revision: 1,
        role: SubagentRole::Scout,
        label: format!("Helper {run_id}"),
        task_preview: "Investigate module".to_owned(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: 1_000,
        updated_at: 1_000,
        finished_at: None,
        model_id: "claude-sonnet-4-5".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 1,
        tokens: 150,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    };
    AcceptBackgroundRunInput {
        authority: authority(run_id, chat_id),
        snapshot,
        task: "Investigate module".to_owned(),
        group_id: Some(group_id),
        resumed_from_run_id: None,
    }
}
