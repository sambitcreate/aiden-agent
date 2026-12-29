#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]

mod background_subagent_bridge_management;
mod background_subagent_runtime_retry;
mod background_subagent_runtime_worktree;
mod forked_context_cached_runtime;
mod forked_context_child_compaction;
mod forked_context_pruned_retry;
mod lsp_prepass_core;
mod lsp_prepass_io;
mod mcp_remote_transport;
mod retry_permission_limit;
mod subagent_acceptance_gate;
mod subagent_child_harness_compat;
mod subagent_child_watchdog;
mod subagent_custom_agents_runtime;
mod subagent_escalation_v2_detach;
mod subagent_file_mutation_core;
mod subagent_file_mutation_transaction;
mod subagent_file_mutator;
mod subagent_file_mutator_io;
mod subagent_mcp_bounded_fetch;
mod subagent_mcp_client_core;
mod subagent_mcp_credential_core;
mod subagent_mcp_inventory_core;
mod subagent_mcp_mutation;
mod subagent_mcp_mutation_approval;
mod subagent_mcp_read;
mod subagent_model_verification_retry;
mod subagent_shell;
mod subagent_shell_runner_io;
mod subagent_structured_output_runtime;
mod subagent_watchdog;
mod subagent_web_proxy;
mod subagent_workspace_write;
mod subagent_worktree_manager;
mod workflow_custom_agents;
mod workflow_lanes_core;
mod workflow_lanes_executor;
mod workflow_resources;
mod workflow_resume_service;
mod workflow_reuse_core;
mod workflow_script_ast;
mod workflow_script_orchestrator;
mod workflow_script_sandbox;
mod workflow_supervisor_support;

/// The record of a worktree no test reads.
fn fake_managed_worktree() -> aiden_subagent_tools::file_mutation::workspace_write::ManagedWorktreeInfo {
    aiden_subagent_tools::file_mutation::workspace_write::ManagedWorktreeInfo {
        repository_path: "/tmp/repository".to_owned(),
        worktree_path: "/tmp/worktree".to_owned(),
        branch: "aiden/subagent-new".to_owned(),
        worktree_git_dir: None,
        ownership_token: None,
        worktree_device: None,
        worktree_inode: None,
        created_from_head: "0".repeat(40),
    }
}
