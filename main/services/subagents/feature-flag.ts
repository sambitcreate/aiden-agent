import type { AgentTool } from "@earendil-works/pi-agent-core";

export const SUBAGENTS_FEATURE_FLAG = "AIDEN_SUBAGENTS_ENABLED";
export const SUBAGENT_V2_FEATURE_FLAG = "AIDEN_SUBAGENTS_V2_ENABLED";
export const SUBAGENT_CHILD_WEB_FEATURE_FLAG =
  "AIDEN_SUBAGENT_CHILD_WEB_ENABLED";
export const SUBAGENT_CHILD_MCP_FEATURE_FLAG =
  "AIDEN_SUBAGENT_CHILD_MCP_ENABLED";
export const SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG =
  "AIDEN_SUBAGENT_CHILD_MCP_MUTATIONS_ENABLED";
export const SUBAGENT_CHILD_WRITE_FEATURE_FLAG =
  "AIDEN_SUBAGENT_CHILD_WRITE_ENABLED";
export const SUBAGENT_CHILD_SHELL_FEATURE_FLAG =
  "AIDEN_SUBAGENT_CHILD_SHELL_ENABLED";
export const SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG =
  "AIDEN_SUBAGENT_CHILD_DELEGATION_ENABLED";
export const SUBAGENT_BACKGROUND_FEATURE_FLAG =
  "AIDEN_SUBAGENT_BACKGROUND_ENABLED";
export const SUBAGENT_WORKTREE_FEATURE_FLAG =
  "AIDEN_SUBAGENT_WORKTREE_ENABLED";
export const SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG =
  "AIDEN_SUBAGENT_STRUCTURED_OUTPUT_ENABLED";
export const SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG =
  "AIDEN_SUBAGENT_ACCEPTANCE_GATES_ENABLED";
export const SUBAGENT_LSP_PREPASS_FEATURE_FLAG =
  "AIDEN_SUBAGENT_LSP_PREPASS_ENABLED";
export const SUBAGENT_CUSTOM_AGENTS_FEATURE_FLAG =
  "AIDEN_SUBAGENT_CUSTOM_AGENTS_ENABLED";
export const SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG =
  "AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY";
export const SUBAGENT_WATCHDOG_FEATURE_FLAG =
  "AIDEN_SUBAGENT_WATCHDOG_ENABLED";
export const SUBAGENT_AGENT_MEMORY_FEATURE_FLAG =
  "AIDEN_SUBAGENT_AGENT_MEMORY_ENABLED";
export const SUBAGENT_REFINEMENTS_FEATURE_FLAG =
  "AIDEN_SUBAGENT_REFINEMENTS_ENABLED";
export const SUBAGENT_FORK_MODE_V2_FEATURE_FLAG =
  "AIDEN_SUBAGENT_FORK_MODE_V2_ENABLED";
export const SUBAGENT_PIPELINES_FEATURE_FLAG =
  "AIDEN_SUBAGENT_PIPELINES_ENABLED";
export const SUBAGENT_WORKFLOW_SCRIPTS_FEATURE_FLAG =
  "AIDEN_SUBAGENT_WORKFLOW_SCRIPTS_ENABLED";
export const SUBAGENT_WORKFLOW_RESUME_FEATURE_FLAG =
  "AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED";
export const SUBAGENT_HISTORY_DISABLED_ERROR =
  "Subagent history is unavailable while subagents are disabled.";

/**
 * Native subagents are available by default after the packaged soak gate.
 * Keep the existing environment variable as an emergency rollback switch.
 */
export function subagentsEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return environment[SUBAGENTS_FEATURE_FLAG]?.trim() !== "0";
}

/**
 * Select the canonical V2 lifecycle only while the whole feature is live.
 * Either switch set to `0` rolls production back to the V1 store; no V2 file
 * is opened, migrated, or mutated on that path.
 */
export function subagentV2Enabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentsEnabled(environment) &&
    environment[SUBAGENT_V2_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for host-proxied child web access. */
export function subagentChildWebEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_CHILD_WEB_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for server-declared read-only child MCP access. */
export function subagentChildMcpEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_CHILD_MCP_FEATURE_FLAG]?.trim() !== "0"
  );
}

/**
 * Independent default-on rollback for foreground, approval-bound child MCP
 * mutations after the Phase 5C activation gate.
 */
export function subagentChildMcpMutationsEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentChildMcpEnabled(environment) &&
    environment[SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for approval-bound foreground child writes. */
export function subagentChildWriteEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_CHILD_WRITE_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for attended full-host child shell execution. */
export function subagentChildShellEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_CHILD_SHELL_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for bounded foreground depth-2 delegation. */
export function subagentChildDelegationEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for durable read-only app-lifetime runs. */
export function subagentBackgroundEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_BACKGROUND_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for per-subagent managed Git worktree isolation. */
export function subagentWorktreeEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_WORKTREE_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for schema-validated subagent structured output (`outputSchema` + `submit_result`). */
export function subagentStructuredOutputEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for tiered host-verified acceptance gates & background writer review-required. */
export function subagentAcceptanceGatesEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for deterministic workspace LSP pre-pass diagnostics (Slice B3). */
export function subagentLspPrepassEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_LSP_PREPASS_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for Aiden-native custom Markdown subagents (Slice C1). */
export function subagentCustomAgentsEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_CUSTOM_AGENTS_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for strict provider response-model ID verification (Slice C3). */
export function subagentResponseModelVerifyEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG]?.trim() !== "0"
  );
}

/**
 * Independent rollback switch for the opt-in second-model subagent watchdog (Slice B4).
 * Even when this capability flag is on, `settings.subagentWatchdog.enabled` defaults to `false`.
 */
export function subagentWatchdogEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_WATCHDOG_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for per-agent MEMORY.md (Slice C2). */
export function subagentAgentMemoryEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_AGENT_MEMORY_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for evidence-backed refinement overlays (Slice C2). */
export function subagentRefinementsEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_REFINEMENTS_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for smart cached `"full"` -> 64 KiB `"pruned"` fork mode (Slice C4). */
export function subagentForkModeV2Enabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for declarative multi-stage lane pipelines (Slice D1). */
export function subagentPipelinesEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    environment[SUBAGENT_PIPELINES_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for sandboxed scripted workflows & named resources (Slice D2). */
export function subagentWorkflowScriptsEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentPipelinesEnabled(environment) &&
    environment[SUBAGENT_WORKFLOW_SCRIPTS_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Independent default-on rollback for V2 workflow persistence, content-addressed step reuse & 24h auto-resume (Slice D3). */
export function subagentWorkflowResumeEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return (
    subagentV2Enabled(environment) &&
    subagentPipelinesEnabled(environment) &&
    environment[SUBAGENT_WORKFLOW_RESUME_FEATURE_FLAG]?.trim() !== "0"
  );
}

/** Aggregate release evidence follows the same runtime capability boundary. */
export function subagentHealthMetricsEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  return subagentsEnabled(environment);
}

export function assertSubagentHistoryEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): void {
  if (!subagentsEnabled(environment)) {
    throw new Error(SUBAGENT_HISTORY_DISABLED_ERROR);
  }
}

/**
 * The single registration seam for the model-facing tool. The factory is not
 * evaluated while disabled, so tool construction cannot gain side effects.
 */
export function registerSubagentTool(
  tools: AgentTool[],
  createTool: (() => AgentTool) | undefined,
  environment: Readonly<Record<string, string | undefined>> = process.env,
): void {
  if (!subagentsEnabled(environment)) return;
  if (!createTool) {
    throw new Error(
      "Subagent tool construction is unavailable in this build phase.",
    );
  }
  tools.push(createTool());
}
