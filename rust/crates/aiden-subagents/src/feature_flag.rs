//! Subagent rollout feature flags (1:1 port of `main/services/subagents/feature-flag.ts`).

use std::collections::HashMap;

/// Declares each switch, and [`SUBAGENT_FEATURE_FLAGS`] with every one of them: an app that captures
/// named variables only takes the list, so that a new switch cannot be forgotten there.
macro_rules! switches {
    ($($name:ident = $variable:literal;)+) => {
        $(pub const $name: &str = $variable;)+

        /// The variable of every switch in this module.
        pub const SUBAGENT_FEATURE_FLAGS: &[&str] = &[$($name),+];
    };
}

switches! {
    SUBAGENTS_FEATURE_FLAG = "AIDEN_SUBAGENTS_ENABLED";
    SUBAGENT_V2_FEATURE_FLAG = "AIDEN_SUBAGENTS_V2_ENABLED";
    SUBAGENT_CHILD_WEB_FEATURE_FLAG = "AIDEN_SUBAGENT_CHILD_WEB_ENABLED";
    SUBAGENT_CHILD_MCP_FEATURE_FLAG = "AIDEN_SUBAGENT_CHILD_MCP_ENABLED";
    SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG = "AIDEN_SUBAGENT_CHILD_MCP_MUTATIONS_ENABLED";
    SUBAGENT_CHILD_WRITE_FEATURE_FLAG = "AIDEN_SUBAGENT_CHILD_WRITE_ENABLED";
    SUBAGENT_CHILD_SHELL_FEATURE_FLAG = "AIDEN_SUBAGENT_CHILD_SHELL_ENABLED";
    SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG = "AIDEN_SUBAGENT_CHILD_DELEGATION_ENABLED";
    SUBAGENT_BACKGROUND_FEATURE_FLAG = "AIDEN_SUBAGENT_BACKGROUND_ENABLED";
    SUBAGENT_WORKTREE_FEATURE_FLAG = "AIDEN_SUBAGENT_WORKTREE_ENABLED";
    SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG = "AIDEN_SUBAGENT_STRUCTURED_OUTPUT_ENABLED";
    SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG = "AIDEN_SUBAGENT_ACCEPTANCE_GATES_ENABLED";
    SUBAGENT_LSP_PREPASS_FEATURE_FLAG = "AIDEN_SUBAGENT_LSP_PREPASS_ENABLED";
    SUBAGENT_CUSTOM_AGENTS_FEATURE_FLAG = "AIDEN_SUBAGENT_CUSTOM_AGENTS_ENABLED";
    SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG = "AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY";
    SUBAGENT_WATCHDOG_FEATURE_FLAG = "AIDEN_SUBAGENT_WATCHDOG_ENABLED";
    SUBAGENT_AGENT_MEMORY_FEATURE_FLAG = "AIDEN_SUBAGENT_AGENT_MEMORY_ENABLED";
    SUBAGENT_REFINEMENTS_FEATURE_FLAG = "AIDEN_SUBAGENT_REFINEMENTS_ENABLED";
    SUBAGENT_FORK_MODE_V2_FEATURE_FLAG = "AIDEN_SUBAGENT_FORK_MODE_V2_ENABLED";
    SUBAGENT_PIPELINES_FEATURE_FLAG = "AIDEN_SUBAGENT_PIPELINES_ENABLED";
    SUBAGENT_WORKFLOW_SCRIPTS_FEATURE_FLAG = "AIDEN_SUBAGENT_WORKFLOW_SCRIPTS_ENABLED";
    SUBAGENT_WORKFLOW_RESUME_FEATURE_FLAG = "AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED";
}

pub const SUBAGENT_HISTORY_DISABLED_ERROR: &str = "Subagent history is unavailable while subagents are disabled.";

fn not_zero(env: &HashMap<String, String>, key: &str) -> bool {
    env.get(key).map(|v| v.trim()) != Some("0")
}

pub fn subagents_enabled(env: &HashMap<String, String>) -> bool {
    not_zero(env, SUBAGENTS_FEATURE_FLAG)
}

pub fn subagent_v2_enabled(env: &HashMap<String, String>) -> bool {
    subagents_enabled(env) && not_zero(env, SUBAGENT_V2_FEATURE_FLAG)
}

pub fn subagent_child_web_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_CHILD_WEB_FEATURE_FLAG)
}

pub fn subagent_child_mcp_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_CHILD_MCP_FEATURE_FLAG)
}

pub fn subagent_child_mcp_mutations_enabled(env: &HashMap<String, String>) -> bool {
    subagent_child_mcp_enabled(env) && not_zero(env, SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG)
}

pub fn subagent_child_write_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_CHILD_WRITE_FEATURE_FLAG)
}

pub fn subagent_child_shell_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_CHILD_SHELL_FEATURE_FLAG)
}

pub fn subagent_child_delegation_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG)
}

pub fn subagent_background_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_BACKGROUND_FEATURE_FLAG)
}

pub fn subagent_worktree_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_WORKTREE_FEATURE_FLAG)
}

pub fn subagent_structured_output_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG)
}

pub fn subagent_acceptance_gates_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG)
}

pub fn subagent_lsp_prepass_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_LSP_PREPASS_FEATURE_FLAG)
}

pub fn subagent_custom_agents_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_CUSTOM_AGENTS_FEATURE_FLAG)
}

pub fn subagent_response_model_verify_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG)
}

pub fn subagent_watchdog_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_WATCHDOG_FEATURE_FLAG)
}

pub fn subagent_agent_memory_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_AGENT_MEMORY_FEATURE_FLAG)
}

pub fn subagent_refinements_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_REFINEMENTS_FEATURE_FLAG)
}

pub fn subagent_fork_mode_v2_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_FORK_MODE_V2_FEATURE_FLAG)
}

pub fn subagent_pipelines_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && not_zero(env, SUBAGENT_PIPELINES_FEATURE_FLAG)
}

pub fn subagent_workflow_scripts_enabled(env: &HashMap<String, String>) -> bool {
    subagent_pipelines_enabled(env) && not_zero(env, SUBAGENT_WORKFLOW_SCRIPTS_FEATURE_FLAG)
}

pub fn subagent_workflow_resume_enabled(env: &HashMap<String, String>) -> bool {
    subagent_v2_enabled(env) && subagent_pipelines_enabled(env) && not_zero(env, SUBAGENT_WORKFLOW_RESUME_FEATURE_FLAG)
}

/// Lazily constructs and registers the `subagent` tool only when `subagents_enabled(env)` is true.
pub fn register_subagent_tool<T, F>(
    tools: &mut Vec<T>,
    create_tool: Option<F>,
    env: &HashMap<String, String>,
) -> Result<(), String>
where
    F: FnOnce() -> T,
{
    if !subagents_enabled(env) {
        return Ok(());
    }
    let factory = create_tool.ok_or_else(|| "Subagent tool construction is unavailable.".to_owned())?;
    tools.push(factory());
    Ok(())
}

pub fn assert_subagent_history_enabled(env: &HashMap<String, String>) -> Result<(), String> {
    if !subagents_enabled(env) {
        return Err(SUBAGENT_HISTORY_DISABLED_ERROR.to_owned());
    }
    Ok(())
}
