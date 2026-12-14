//! Subagent generation eligibility (`main/services/subagents/eligibility.ts`).

use std::collections::HashSet;

const ACP_HARNESS_PROVIDERS: [&str; 4] = ["antigravity", "claude-code", "codex-cli", "opencode"];

/// `isAcpHarnessProvider` check used by subagent dispatch eligibility.
pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDERS.contains(&provider_id) || provider_id.starts_with("acp:")
}

/// The isolated child inference worker accepts model requests, not ACP sessions.
pub fn can_dispatch_subagent_model(provider_id: &str) -> bool {
    !is_acp_harness_provider(provider_id)
}

/// Input to [`subagents_allowed_for_generation`].
#[derive(Debug, Clone, Default)]
pub struct SubagentEligibilityInput<'a> {
    pub assistant_mode: bool,
    pub provider_id: Option<&'a str>,
    pub allow_subagents: bool,
    pub usage_source: Option<&'a str>,
    pub excluded_tool_names: Option<&'a HashSet<String>>,
    pub workspace_id: Option<&'a str>,
    pub folder_path: Option<&'a str>,
    pub permission: &'a str,
}

/// `subagentsAllowedForGeneration`.
pub fn subagents_allowed_for_generation(input: &SubagentEligibilityInput<'_>) -> bool {
    !input.assistant_mode
        && !input.provider_id.is_some_and(|p| !can_dispatch_subagent_model(p))
        && input.allow_subagents
        && input.usage_source == Some("chat")
        && !input.excluded_tool_names.is_some_and(|set| set.contains("subagent"))
        && input.workspace_id.is_some_and(|s| !s.is_empty())
        && input.folder_path.is_some_and(|s| !s.is_empty())
        && input.permission != "none"
}

/// Input to [`subagent_workspace_write_allowed_for_generation`].
#[derive(Debug, Clone, Copy)]
pub struct SubagentWorkspaceWriteEligibilityInput<'a> {
    pub subagents_allowed: bool,
    pub child_write_rollout: bool,
    pub v2_store_selected: bool,
    pub workspace_permission: Option<&'a str>,
    pub generation_permission: &'a str,
}

/// `subagentWorkspaceWriteAllowedForGeneration`.
pub fn subagent_workspace_write_allowed_for_generation(input: &SubagentWorkspaceWriteEligibilityInput<'_>) -> bool {
    input.subagents_allowed
        && input.child_write_rollout
        && input.v2_store_selected
        && matches!(input.workspace_permission, Some("ask" | "full"))
        && matches!(input.generation_permission, "ask" | "full")
}
