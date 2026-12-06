import { Type } from "typebox";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import {
  isSubagentManagementToolActionName,
  MAX_SUBAGENT_LABEL_CHARS,
  MAX_SUBAGENT_REQUESTED_MCP_SERVERS,
  MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER,
  MAX_SUBAGENT_REQUESTED_TURNS,
  MAX_SUBAGENT_STEER_INSTRUCTION_CHARS,
  MAX_SUBAGENT_TASK_CHARS,
  MAX_SUBAGENT_TASKS_PER_CALL,
  MAX_SUBAGENT_WAIT_TIMEOUT_MS,
  parseSubagentManagementToolAction,
  SUBAGENT_FORK_MODES,
  SUBAGENT_SAFE_LABEL_PATTERN,
  type SubagentManagementToolAction,
} from "./contracts.js";
import type { SubagentRequestableMcpInventoryV2 } from "./request-capabilities-v2.js";
import type { SubagentSupervisor } from "./subagent-supervisor.js";
import { subagentModelKey, type SubagentModelToolOptions } from "./subagent-model-selection.js";
import { SUBAGENT_PARENT_SECURITY_GUIDANCE } from "./role-catalog.js";
import { GENERATION_THINKING_LEVELS } from "../../../renderer/shared/generation-thinking.js";
import { isRecord } from "../../shared/guards.js";
import {
  SUBAGENT_ACCEPTANCE_COMMAND_MAX_CHARS,
  SUBAGENT_ACCEPTANCE_MAX_TIMEOUT_MS,
  SUBAGENT_ACCEPTANCE_MIN_TIMEOUT_MS,
  SUBAGENT_ACCEPTANCE_MODES,
  SUBAGENT_ACCEPTANCE_STRING_SHORTHANDS,
} from "./subagent-acceptance-core.js";
import type { ApprovedCustomAgentInventoryItem } from "./agent-discovery.js";
import { MAX_CUSTOM_AGENT_NAME_CHARS } from "./agent-definition-core.js";
import { snapshotExactPlainRecord } from "../../shared/plain-record.js";
import {
  MAX_STAGES_PER_LANE,
  MAX_WORKFLOW_BLOCK_ON_VERDICTS,
  MAX_WORKFLOW_LANES,
  MAX_WORKFLOW_STAGE0_CONCURRENCY,
  MIN_WORKFLOW_STAGE0_CONCURRENCY,
  parseSubagentPipelineRequest,
  WORKFLOW_HANDOFF_MODES,
  WORKFLOW_ISOLATION_MODES,
  type SubagentPipelineRequest,
} from "./workflow-lanes-core.js";
import {
  parseWorkflowScriptRequest,
  type WorkflowScriptRequest,
} from "./workflow-script-orchestrator.js";
import { MAX_WORKFLOW_SCRIPT_BYTES } from "./workflow-script-ast.js";
import {
  isSafeSubagentIdentifier,
  MAX_SUBAGENT_WORKFLOW_ID_CHARS,
} from "../../../renderer/shared/subagent-runs.js";

function textResult(text: string): AgentToolResult<null> {
  return { content: [{ type: "text", text }], details: null };
}

/**
 * One MCP scope shape for every inventory. The requestable servers and tools
 * are returned by the `list` action, never declared here, so connecting or
 * disconnecting a server leaves the cached tool list unchanged. The host
 * resolves every requested pair against its live inventory and lane before
 * any child launches (`resolveRequestedSubagentCapabilitiesV2`).
 */
function mcpScopeSchema(description: string) {
  return Type.Object(
    {
      serverId: Type.String({
        minLength: 1,
        description: 'Exact server ID from action "list".',
      }),
      tools: Type.Array(Type.String({ minLength: 1, description }), {
        minItems: 1,
        maxItems: MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER,
      }),
    },
    { additionalProperties: false },
  );
}

function capabilitySchema(
  writeEnabled: boolean,
  mutationsDeclared: boolean,
  shellEnabled: boolean,
  delegationEnabled: boolean,
) {
  const mcpScope = mcpScopeSchema(
    'Exact server-declared read-only tool name listed for this server by action "list".',
  );
  const mutationScope = mcpScopeSchema(
    'Exact mutating tool name listed for this server by action "list". Every call requires attended one-shot approval.',
  );
  return Type.Object(
    {
      workspaceRead: Type.Boolean({
        description: "Request bounded read-only access to the selected workspace.",
      }),
      ...(writeEnabled
        ? {
            workspaceWrite: Type.Optional(
              Type.Boolean({
                description:
                  "Request foreground workspace-write authority. Implementer uses one run-scoped grant in Ask or implicit Full access; other roles require exact one-shot approval. Changed targets are refused.",
              }),
            ),
          }
        : {}),
      ...(shellEnabled
        ? {
            shell: Type.Optional(
              Type.Boolean({
                description:
                  "Request full-host command execution. Implementer uses one run-scoped grant in Ask or implicit Full access; other roles require exact Allow once. Commands are not OS-sandboxed or rolled back.",
              }),
            ),
          }
        : {}),
      ...(delegationEnabled
        ? {
            delegate: Type.Optional(
              Type.Boolean({
                description:
                  "Request one bounded foreground nesting level. Only a depth-1 child may receive a child-safe delegation tool; depth-2 children cannot delegate.",
              }),
            ),
          }
        : {}),
      web: Type.Optional(
        Type.Boolean({
          description: "Request host-proxied web search. Every exact call still needs approval.",
        }),
      ),
      mcp: Type.Optional(
        Type.Array(mcpScope, {
          maxItems: MAX_SUBAGENT_REQUESTED_MCP_SERVERS,
        }),
      ),
      ...(mutationsDeclared
        ? {
            mcpMutations: Type.Optional(
              Type.Array(mutationScope, {
                maxItems: MAX_SUBAGENT_REQUESTED_MCP_SERVERS,
                description:
                  "Request exact foreground mutating MCP tools. Calls are never retried automatically and have no rollback.",
              }),
            ),
          }
        : {}),
    },
    { additionalProperties: false },
  );
}

/** Which optional request fields the declaration carries; settings, not inventories. */
export interface SubagentToolDeclarationOptions {
  chatBatch?: import("./subagent-chat-batch.js").SubagentChatBatch;
  listHelpers?: () => Promise<readonly { runId: string; label: string; role: string }[]>;
  listMcpInventory?: (
    signal?: AbortSignal,
  ) => Promise<readonly SubagentRequestableMcpInventoryV2[]>;
  listMcpMutationInventory?: (
    signal?: AbortSignal,
  ) => Promise<readonly SubagentRequestableMcpInventoryV2[]>;
  /** Declare `mcpMutations`. Defaults to whether any mutating tool is requestable. */
  mcpMutationsDeclared?: boolean;
  /** Declare per-task `model` and `effort`. Defaults to whether a model choice exists. */
  modelChoiceDeclared?: boolean;
  /** Declare per-task `worktree` isolation option when `AIDEN_SUBAGENT_WORKTREE_ENABLED` is on. */
  worktreeDeclared?: boolean;
  /**
   * Declare background-by-default `execution` and management actions
   * (`status|wait|stop|steer|retry|resume|detach`). Strictly static / feature-flag
   * gated so cached prompt prefixes remain byte-identical across turns.
   */
  backgroundDeclared?: boolean;
  /**
   * Declare per-task `outputSchema` for schema-validated `submit_result`
   * structured output. Strictly static / feature-flag gated for prompt-cache stability.
   */
  structuredOutputDeclared?: boolean;
  /**
   * Declare per-task `acceptance` and `gate` for host-verified acceptance gates
   * and independent `reviewer` passes. Strictly static / feature-flag gated.
   */
  acceptanceGatesDeclared?: boolean;
  /**
   * Declare optional per-task `agent` for approved custom Markdown subagents.
   * Strictly static / feature-flag gated so cached prompt prefixes never drift
   * when custom agent files change; live approved agents come from `action: "list"`.
   */
  customAgentsDeclared?: boolean;
  /**
   * Declare optional `forkMode` (`"auto" | "full" | "pruned"`) valid only with `context: "fork"`.
   * Strictly static / feature-flag gated (`AIDEN_SUBAGENT_FORK_MODE_V2_ENABLED`).
   */
  forkModeDeclared?: boolean;
  /**
   * Declare action `"run_pipeline"` and static `pipeline` schema for declarative
   * multi-stage lane pipelines (Slice D1). Strictly static / feature-flag gated
   * (`AIDEN_SUBAGENT_PIPELINES_ENABLED`), excluded from Bots, depth-2 children,
   * and unattended/goal turns.
   */
  pipelinesDeclared?: boolean;
  /**
   * Declare actions `"run_workflow"` and `"validate_workflow"` with static
   * `workflow` schema for sandboxed scripted workflows & named resources
   * (Slice D2). Strictly static / feature-flag gated
   * (`AIDEN_SUBAGENT_WORKFLOW_SCRIPTS_ENABLED`, requiring `pipelinesDeclared`),
   * excluded from Bots, depth-2 children, and unattended/goal turns.
   */
  workflowScriptsDeclared?: boolean;
  /**
   * Declare action `"resume_workflow"` and optional `reuseFrom` workflow ID
   * on `pipeline` and `workflow` requests (Slice D3). Strictly static /
   * feature-flag gated (`AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED`, requiring
   * `pipelinesDeclared`), excluded from Bots, depth-2 children, and
   * unattended/goal turns.
   */
  workflowResumeDeclared?: boolean;
}

export interface SubagentToolExecutor {
  execute: SubagentSupervisor["execute"];
  manage?: (action: SubagentManagementToolAction, signal?: AbortSignal) => Promise<string>;
  /** Execute a validated declarative multi-stage lane pipeline (`action: "run_pipeline"`). */
  runPipeline?: (pipeline: SubagentPipelineRequest, signal?: AbortSignal) => Promise<string>;
  /** Execute a validated sandboxed workflow script or named resource (`action: "run_workflow"`). */
  runWorkflow?: (workflow: WorkflowScriptRequest, signal?: AbortSignal) => Promise<string>;
  /** Dry-validate a workflow script/resource without spawning or launching (`action: "validate_workflow"`). */
  validateWorkflow?: (workflow: WorkflowScriptRequest) => Promise<string>;
  /** Resume a persisted interrupted/failed/partial/stopped workflow (`action: "resume_workflow"`). */
  resumeWorkflow?: (workflowId: string, signal?: AbortSignal) => Promise<string>;
  /** Live approved custom agents returned ONLY by `action: "list"`. */
  listCustomAgents?: () => Promise<readonly ApprovedCustomAgentInventoryItem[]>;
}

/** What the `list` action returns: the live inventories the description no longer carries. */
export function subagentToolInventory(
  mcpInventory: readonly SubagentRequestableMcpInventoryV2[],
  mcpMutationInventory: readonly SubagentRequestableMcpInventoryV2[],
  modelOptions: SubagentModelToolOptions | undefined,
  customAgents?: readonly ApprovedCustomAgentInventoryItem[],
) {
  const models = modelOptions?.models ?? [];
  return {
    status: "listed" as const,
    mcp: mcpInventory.map(({ serverId, tools }) => ({ serverId, tools: [...tools] })),
    mcpMutations: mcpMutationInventory.map(({ serverId, tools }) => ({
      serverId,
      tools: [...tools],
    })),
    ...(models.length > 0 ? { currentModel: subagentModelKey(models[0]!) } : {}),
    models: models.map((model) => ({
      model: subagentModelKey(model),
      label: model.modelLabel,
      provider: model.providerLabel,
    })),
    efforts: modelOptions ? [...modelOptions.efforts] : [],
    ...(customAgents !== undefined
      ? {
          agents: customAgents.map((agent) => ({
            name: agent.name,
            baseRole: agent.baseRole,
            description: agent.description,
            source: agent.source,
          })),
        }
      : {}),
  };
}

export function createSubagentTool(
  supervisor: SubagentToolExecutor,
  mcpInventory: readonly SubagentRequestableMcpInventoryV2[] = [],
  writeEnabled = false,
  mcpMutationInventory: readonly SubagentRequestableMcpInventoryV2[] = [],
  shellEnabled = false,
  delegationEnabled = false,
  modelOptions?: SubagentModelToolOptions,
  declaration: SubagentToolDeclarationOptions = {},
): AgentTool {
  const mutationsDeclared = declaration.mcpMutationsDeclared ?? mcpMutationInventory.length > 0;
  const modelChoiceDeclared = declaration.modelChoiceDeclared ?? modelOptions !== undefined;
  const worktreeDeclared = declaration.worktreeDeclared === true;
  const backgroundDeclared = declaration.backgroundDeclared === true;
  const structuredOutputDeclared = declaration.structuredOutputDeclared === true;
  const acceptanceGatesDeclared = declaration.acceptanceGatesDeclared === true;
  const customAgentsDeclared = declaration.customAgentsDeclared === true;
  const forkModeDeclared = declaration.forkModeDeclared === true;
  const pipelinesDeclared = declaration.pipelinesDeclared === true;
  const workflowScriptsDeclared = pipelinesDeclared && declaration.workflowScriptsDeclared === true;
  const workflowResumeDeclared = pipelinesDeclared && declaration.workflowResumeDeclared === true;
  const capabilities = capabilitySchema(
    writeEnabled,
    mutationsDeclared,
    shellEnabled,
    delegationEnabled,
  );
  const writeDescription = writeEnabled
    ? "When the user asks a helper to change files, request workspaceWrite for that task. For file edits alone leave shell off. Workspace-write is a positive foreground authority request; implementer uses a run grant while other roles require exact one-shot owner approval. Only write_file/edit_file calls are exposed. "
    : "";
  const shellDescription = shellEnabled
    ? "Shell is a positive full-host execution request: implementer uses a run grant while other roles require exact Allow once. Commands use only a minimal environment, are not OS-sandboxed or rolled back, may use arbitrary network access, and deliberately detached processes may survive cancellation. "
    : "";
  // Implementer exists only to write or run commands. When neither lane can
  // be requested (flags off, read-only turn, or V1 rollback), do not advertise
  // a coding role whose child would silently receive read tools only.
  const implementerAvailable = writeEnabled || shellEnabled;
  const roles = implementerAvailable
    ? ["scout", "planner", "reviewer", "implementer"]
    : ["scout", "planner", "reviewer"];
  const roleDescription = implementerAvailable
    ? "Delegate 1–4 bounded tasks to scout, planner, reviewer, or implementer agents. Omitted task capabilities use role defaults: scout/planner/reviewer read-only; implementer requests workspace writes and shell, with no web, MCP, or nesting. When the batch root is omitted, Aiden infers only their exact union. Full workspace permission authorizes implementer writes and shell for the run; Ask requests one separate grant per lane on first use. All requests remain within parent authority and rollout flags."
    : "Delegate 1–4 bounded tasks to scout, planner, or reviewer agents. Omitted task capabilities use read-only role defaults. When the batch root is omitted, Aiden infers only their exact union. The implementer role is unavailable for this response because neither workspace writes nor shell can be requested.";
  const delegationDescription = delegationEnabled
    ? "Delegation is a positive foreground request. A permitted depth-1 child may launch one bounded depth-2 batch with fresh context by default or an explicit immutable user-visible fork; depth-2 children cannot delegate. "
    : "";
  const modelDescription = modelChoiceDeclared
    ? 'Omit model and effort unless the user asks for a specific model or reasoning effort; children inherit the current model by default. Action "list" returns the requestable models and efforts; when it lists none, omit both. Put model and effort inside each requested task. A different model starts at its own default effort. An unsupported model or effort fails the batch. Model choice never changes a child\'s permissions or approvals. '
    : "";
  const taskFields = modelChoiceDeclared
    ? "role, label, task, optional maxTurns, optional narrower capabilities, optional model, and optional effort"
    : "role, label, task, optional maxTurns, and optional narrower capabilities";
  const executionDescription = backgroundDeclared
    ? 'Subagents run in the background by default and return immediately. Reports arrive as notices in this chat — do not poll in a loop. Pass execution: "foreground" only when you need the result synchronously in this turn. Management actions: "status", "wait" (<=30s), "stop", "steer" (<=8000 chars), "retry", "resume" (fresh run with bounded prior transcript + instruction), and "detach" (move an eligible foreground run to the background). Timing, deadlines, and run IDs are host-owned. A read-only task may request maxTurns up to 128; omission keeps 24 turns. Never send deadline or other budget fields. '
    : "Timing, deadlines, and run IDs are host-owned. A read-only task may request maxTurns up to 128; omission keeps 24 turns. Never send execution, deadline, or other budget fields. ";
  const structuredOutputDescription = structuredOutputDeclared
    ? "A task may include an optional outputSchema (JSON Schema <= 16 KiB, no regex keywords, local #/$defs only) requiring the child to call submit_result with matching JSON. "
    : "";
  const acceptanceGatesDescription = acceptanceGatesDeclared
    ? 'A task may include acceptance ("auto" | "none" | "attested" | "checked" | { mode, verify, reviewRequired }) or shorthand gate (never both). Background writers default to checked + independent reviewer unless acceptance: "none" is passed; foreground writers default to checked. '
    : "";
  const customAgentsDescription = customAgentsDeclared
    ? 'A task may optionally specify an approved custom agent name via agent (discoverable via action "list"); custom agents can only narrow their baseRole and never widen capabilities or bypass approvals. '
    : "";
  const forkModeDescription = forkModeDeclared
    ? 'When context is "fork", optional forkMode ("auto" default, "full", or "pruned") controls whether Aiden reuses the warm parent prompt cache ("full") or falls back to a bounded 64 KiB redacted projection ("pruned"). '
    : "";
  const pipelinesDescription = pipelinesDeclared
    ? 'Use action "run_pipeline" with a declarative pipeline ({ lanes, concurrency, failFast, isolation }) to run up to 8 parallel lanes of sequential stages (up to 8 stages/lane, 32 total) in-process without parent round-trips; "lane-worktree" shares one Git worktree per lane while keeping reviewer stages read-only. '
    : "";
  const workflowScriptsDescription = workflowScriptsDeclared
    ? 'Use action "run_workflow" (or "validate_workflow" for dry checks with zero launches) with workflow ({ script | resource, args?, label?, capabilities?, isolation? }) for sandboxed JS workflows or built-in named resources ("parallel", "review-loop", "verify-and-fix") and approved project .aiden/workflows/*.mjs files. Ad-hoc scripts may use runs.run/runs.all but can never call runs.host. '
    : "";
  const workflowResumeDescription = workflowResumeDeclared
    ? 'Use action "resume_workflow" with workflowId to resume an interrupted, failed, partial, or stopped workflow in this chat with content-addressed step reuse, or pass reuseFrom on pipeline/workflow to reuse verified completed steps from a prior workflow in the same chat and workspace. '
    : "";
  const actionEnum = [
    "run",
    "list",
    ...(backgroundDeclared ? ["status", "wait", "stop", "steer", "retry", "resume", "detach"] : []),
    ...(pipelinesDeclared ? ["run_pipeline"] : []),
    ...(workflowScriptsDeclared ? ["run_workflow", "validate_workflow"] : []),
    ...(workflowResumeDeclared ? ["resume_workflow"] : []),
  ];
  const verifyGateSchema = Type.Union([
    Type.String({
      minLength: 1,
      maxLength: SUBAGENT_ACCEPTANCE_COMMAND_MAX_CHARS,
      description: "Host-side shell command run after child completion to verify acceptance.",
    }),
    Type.Object(
      {
        command: Type.String({
          minLength: 1,
          maxLength: SUBAGENT_ACCEPTANCE_COMMAND_MAX_CHARS,
        }),
        output: Type.Optional(Type.String({ enum: ["json"] })),
        schema: Type.Optional(Type.Object({}, { additionalProperties: true })),
        timeoutMs: Type.Optional(
          Type.Integer({
            minimum: SUBAGENT_ACCEPTANCE_MIN_TIMEOUT_MS,
            maximum: SUBAGENT_ACCEPTANCE_MAX_TIMEOUT_MS,
          }),
        ),
      },
      { additionalProperties: false },
    ),
  ]);
  return {
    name: "subagent",
    label: "Delegate to Subagents",
    description: `${roleDescription} ${declaration.listHelpers ? `For a follow-up, call action "list" for this chat’s helpers and set previousRunId on the task to continue that finished helper with its saved conversation under fresh permissions. Use the prior role and label. ${backgroundDeclared ? 'A follow-up always runs in the foreground and returns its result in this turn. Use "resume" only for a background run that stopped or needs attention. ' : ""}` : ""}${writeDescription}${shellDescription}${delegationDescription}Web and server-declared read-only MCP capabilities are requests, not grants; each exact egress call pauses for owner approval, and the configured server controls the actual effect. Mutating MCP is a separate positive request: every exact call pauses for one-shot owner approval, the configured server controls the effect, rollback is unavailable, and Aiden never retries automatically. When supplied, task capabilities may only narrow their matching root lane. Call with action "list" to see the requestable read-only and mutating MCP tools before requesting any. Context is fresh by default; request a bounded conversation fork only when persisted user-visible decisions or attachments are required. ${forkModeDescription}${pipelinesDescription}${workflowScriptsDescription}${workflowResumeDescription}${executionDescription}${structuredOutputDescription}${acceptanceGatesDescription}${customAgentsDescription}Each task contains ${taskFields}. ${modelDescription}Use for parallel evidence gathering, comparison, planning, implementation, or fresh review. You must reconcile their ordered results and write the final synthesis. ${SUBAGENT_PARENT_SECURITY_GUIDANCE}`,
    parameters: Type.Object(
      {
        action: Type.Optional(
          Type.String({
            enum: actionEnum,
            description: backgroundDeclared
              ? pipelinesDeclared
                ? workflowScriptsDeclared
                  ? '"run" (default) launches tasks; "list" returns requestable MCP tools, models and efforts; "run_pipeline" executes a declarative multi-stage lane pipeline; "run_workflow" executes a sandboxed JS workflow or named resource ("validate_workflow" dry-checks with zero launches); "status", "wait", "stop", "steer", "retry", "resume", and "detach" manage existing subagent runs.'
                  : '"run" (default) launches tasks; "list" returns requestable MCP tools, models and efforts; "run_pipeline" executes a declarative multi-stage lane pipeline; "status", "wait", "stop", "steer", "retry", "resume", and "detach" manage existing subagent runs.'
                : '"run" (default) launches tasks; "list" returns requestable MCP tools, models and efforts; "status", "wait", "stop", "steer", "retry", "resume", and "detach" manage existing subagent runs.'
              : pipelinesDeclared
                ? workflowScriptsDeclared
                  ? '"list" returns the requestable MCP tools, models and efforts and launches nothing; "run_pipeline" executes a declarative multi-stage lane pipeline; "run_workflow" executes a sandboxed JS workflow or named resource ("validate_workflow" dry-checks with zero launches); "run" (the default) launches the tasks.'
                  : '"list" returns the requestable MCP tools, models and efforts and launches nothing; "run_pipeline" executes a declarative multi-stage lane pipeline; "run" (the default) launches the tasks.'
                : '"list" returns the requestable MCP tools, models and efforts and launches nothing; "run" (the default) launches the tasks.',
          }),
        ),
        ...(backgroundDeclared
          ? {
              execution: Type.Optional(
                Type.String({
                  enum: ["background", "foreground"],
                  description:
                    'Default "background" returns immediately and delivers reports as chat notices. Pass "foreground" only when you need the result synchronously in this turn.',
                }),
              ),
              runId: Type.Optional(
                Type.String({
                  minLength: 1,
                  description:
                    'Target subagent run ID for "status", "wait", "stop", "steer", "retry", "resume", or "detach".',
                }),
              ),
              groupId: Type.Optional(
                Type.String({
                  minLength: 1,
                  description: 'Target subagent batch group ID for "status" or "wait".',
                }),
              ),
              timeoutMs: Type.Optional(
                Type.Integer({
                  minimum: 1,
                  maximum: MAX_SUBAGENT_WAIT_TIMEOUT_MS,
                  description: `Maximum wait time in milliseconds for action "wait" (up to ${MAX_SUBAGENT_WAIT_TIMEOUT_MS} ms).`,
                }),
              ),
              instruction: Type.Optional(
                Type.String({
                  minLength: 1,
                  maxLength: MAX_SUBAGENT_STEER_INSTRUCTION_CHARS,
                  description: 'Follow-up guidance for action "steer" or "resume".',
                }),
              ),
            }
          : {}),
        context: Type.Optional(
          Type.String({
            enum: ["fresh", "fork"],
            description:
              "Use fresh by default. Use fork only when the task depends on decisions or user-visible attachments in this persisted conversation.",
          }),
        ),
        ...(forkModeDeclared
          ? {
              forkMode: Type.Optional(
                Type.String({
                  enum: [...SUBAGENT_FORK_MODES],
                  description:
                    'Valid only when context is "fork". "auto" (default) reuses the warm parent prompt cache ("full") when all preconditions match and falls back to bounded 64 KiB "pruned"; "full" requires a warm cache match; "pruned" always uses the bounded 64 KiB projection.',
                }),
              ),
            }
          : {}),
        capabilities: Type.Optional(capabilities),
        tasks: Type.Optional(
          Type.Array(
            Type.Object(
              {
                // A flat enum is more reliably followed by OpenAI-compatible
                // providers than TypeBox's equivalent `anyOf` + `const` union.
                // `parseSubagentToolRequest` still independently enforces the
                // exact role allowlist before any child can launch.
                role: Type.String({
                  enum: roles,
                  description: `Exactly one of: ${roles.join(", ")}.`,
                }),
                label: Type.String({
                  minLength: 1,
                  maxLength: MAX_SUBAGENT_LABEL_CHARS,
                  pattern: SUBAGENT_SAFE_LABEL_PATTERN,
                  description: "Short user-facing label for this delegated task.",
                }),
                task: Type.String({
                  minLength: 1,
                  maxLength: MAX_SUBAGENT_TASK_CHARS,
                  description: "One self-contained investigation for the child.",
                }),
                ...(declaration.listHelpers
                  ? {
                      previousRunId: Type.Optional(
                        Type.String({
                          description:
                            "Run ID from this chat's helper list. Continue that conversation with fresh permissions.",
                        }),
                      ),
                    }
                  : {}),
                maxTurns: Type.Optional(
                  Type.Integer({
                    minimum: 1,
                    maximum: MAX_SUBAGENT_REQUESTED_TURNS,
                    description:
                      "Read-only investigation turn budget; default 24. Other host limits still apply.",
                  }),
                ),
                capabilities: Type.Optional(capabilities),
                // Free strings: the requestable models and the effort ceiling
                // come from action "list". `parseSubagentToolRequest` checks
                // the shape and the child model resolver refuses any model or
                // effort outside the live policy before a child launches.
                ...(modelChoiceDeclared
                  ? {
                      model: Type.Optional(
                        Type.String({
                          minLength: 1,
                          description:
                            'Only when the user asks for a specific model: a model value from action "list". Omit to inherit the current model.',
                        }),
                      ),
                      effort: Type.Optional(
                        Type.String({
                          enum: [...GENERATION_THINKING_LEVELS],
                          description:
                            'Only when the user asks for a reasoning effort, within the efforts action "list" returns. Omit to use the chosen model\'s default.',
                        }),
                      ),
                    }
                  : {}),
                ...(worktreeDeclared
                  ? {
                      worktree: Type.Optional(
                        Type.Object(
                          {
                            mode: Type.String({
                              enum: ["auto", "isolated", "none"],
                              description:
                                '"auto" (default) isolates background writers and concurrent writers in a managed Git worktree; "isolated" forces a dedicated worktree; "none" stays in the shared checkout.',
                            }),
                          },
                          { additionalProperties: false },
                        ),
                      ),
                    }
                  : {}),
                ...(structuredOutputDeclared
                  ? {
                      outputSchema: Type.Optional(
                        Type.Object(
                          {},
                          {
                            additionalProperties: true,
                            description:
                              "Optional JSON Schema (<= 16 KiB, no regex keywords, local #/$defs only) requiring the child to call submit_result with matching JSON.",
                          },
                        ),
                      ),
                    }
                  : {}),
                ...(acceptanceGatesDeclared
                  ? {
                      acceptance: Type.Optional(
                        Type.Union(
                          [
                            Type.String({
                              enum: [...SUBAGENT_ACCEPTANCE_STRING_SHORTHANDS],
                            }),
                            Type.Object(
                              {
                                mode: Type.Optional(
                                  Type.String({
                                    enum: [...SUBAGENT_ACCEPTANCE_MODES],
                                  }),
                                ),
                                verify: Type.Optional(verifyGateSchema),
                                reviewRequired: Type.Optional(Type.Boolean()),
                              },
                              { additionalProperties: false },
                            ),
                          ],
                          {
                            description:
                              'Optional acceptance gate ("auto" | "none" | "attested" | "checked" | { mode, verify, reviewRequired }). Never combine with gate.',
                          },
                        ),
                      ),
                      gate: Type.Optional(verifyGateSchema),
                    }
                  : {}),
                ...(customAgentsDeclared
                  ? {
                      agent: Type.Optional(
                        Type.String({
                          minLength: 1,
                          maxLength: MAX_CUSTOM_AGENT_NAME_CHARS,
                          description:
                            'Optional approved custom Markdown agent name returned by action "list".',
                        }),
                      ),
                    }
                  : {}),
              },
              { additionalProperties: false },
            ),
            {
              minItems: 1,
              maxItems: MAX_SUBAGENT_TASKS_PER_CALL,
              description: 'Required to delegate; omit with action "list".',
            },
          ),
        ),
        ...(pipelinesDeclared
          ? {
              pipeline: Type.Optional(
                Type.Object(
                  {
                    label: Type.Optional(
                      Type.String({
                        minLength: 1,
                        maxLength: MAX_SUBAGENT_LABEL_CHARS,
                        pattern: SUBAGENT_SAFE_LABEL_PATTERN,
                        description: "Short user-facing label for this pipeline.",
                      }),
                    ),
                    context: Type.Optional(Type.String({ enum: ["fresh", "fork"] })),
                    ...(forkModeDeclared
                      ? {
                          forkMode: Type.Optional(Type.String({ enum: ["auto", "pruned"] })),
                        }
                      : {}),
                    execution: Type.Optional(Type.String({ enum: ["foreground"] })),
                    concurrency: Type.Optional(
                      Type.Integer({
                        minimum: MIN_WORKFLOW_STAGE0_CONCURRENCY,
                        maximum: MAX_WORKFLOW_STAGE0_CONCURRENCY,
                        description: `Stage-0 lane fan-out concurrency (${MIN_WORKFLOW_STAGE0_CONCURRENCY}..${MAX_WORKFLOW_STAGE0_CONCURRENCY}).`,
                      }),
                    ),
                    failFast: Type.Optional(
                      Type.Boolean({
                        description:
                          "When true, a blocked or failed lane cancels sibling lanes; default false isolates failures per lane.",
                      }),
                    ),
                    isolation: Type.Optional(
                      Type.String({
                        enum: [...WORKFLOW_ISOLATION_MODES],
                        description:
                          'Default lane isolation: "shared" or "lane-worktree" (one Git worktree per lane shared across sequential stages).',
                      }),
                    ),
                    capabilities: Type.Optional(capabilities),
                    ...(workflowResumeDeclared
                      ? {
                          reuseFrom: Type.Optional(
                            Type.String({
                              minLength: 1,
                              maxLength: MAX_SUBAGENT_WORKFLOW_ID_CHARS,
                              description:
                                "Optional prior workflow ID in this same chat and workspace whose verified completed steps may be reused.",
                            }),
                          ),
                        }
                      : {}),
                    lanes: Type.Array(
                      Type.Object(
                        {
                          laneId: Type.String({ minLength: 1, maxLength: 64 }),
                          label: Type.Optional(
                            Type.String({
                              minLength: 1,
                              maxLength: MAX_SUBAGENT_LABEL_CHARS,
                              pattern: SUBAGENT_SAFE_LABEL_PATTERN,
                            }),
                          ),
                          isolation: Type.Optional(
                            Type.String({ enum: [...WORKFLOW_ISOLATION_MODES] }),
                          ),
                          stages: Type.Array(
                            Type.Object(
                              {
                                key: Type.String({ minLength: 1, maxLength: 64 }),
                                role: Type.String({ enum: roles }),
                                label: Type.Optional(
                                  Type.String({
                                    minLength: 1,
                                    maxLength: MAX_SUBAGENT_LABEL_CHARS,
                                    pattern: SUBAGENT_SAFE_LABEL_PATTERN,
                                  }),
                                ),
                                task: Type.String({
                                  minLength: 1,
                                  maxLength: MAX_SUBAGENT_TASK_CHARS,
                                }),
                                maxTurns: Type.Optional(
                                  Type.Integer({
                                    minimum: 1,
                                    maximum: MAX_SUBAGENT_REQUESTED_TURNS,
                                  }),
                                ),
                                capabilities: Type.Optional(capabilities),
                                ...(modelChoiceDeclared
                                  ? {
                                      model: Type.Optional(Type.String({ minLength: 1 })),
                                      effort: Type.Optional(
                                        Type.String({ enum: [...GENERATION_THINKING_LEVELS] }),
                                      ),
                                    }
                                  : {}),
                                ...(structuredOutputDeclared
                                  ? {
                                      outputSchema: Type.Optional(
                                        Type.Object({}, { additionalProperties: true }),
                                      ),
                                    }
                                  : {}),
                                ...(acceptanceGatesDeclared
                                  ? {
                                      acceptance: Type.Optional(
                                        Type.Union([
                                          Type.String({
                                            enum: [...SUBAGENT_ACCEPTANCE_STRING_SHORTHANDS],
                                          }),
                                          Type.Object(
                                            {
                                              mode: Type.Optional(
                                                Type.String({
                                                  enum: [...SUBAGENT_ACCEPTANCE_MODES],
                                                }),
                                              ),
                                              verify: Type.Optional(verifyGateSchema),
                                              reviewRequired: Type.Optional(Type.Boolean()),
                                            },
                                            { additionalProperties: false },
                                          ),
                                        ]),
                                      ),
                                      gate: Type.Optional(verifyGateSchema),
                                    }
                                  : {}),
                                ...(customAgentsDeclared
                                  ? {
                                      agent: Type.Optional(
                                        Type.String({
                                          minLength: 1,
                                          maxLength: MAX_CUSTOM_AGENT_NAME_CHARS,
                                        }),
                                      ),
                                    }
                                  : {}),
                                handoff: Type.Optional(
                                  Type.String({ enum: [...WORKFLOW_HANDOFF_MODES] }),
                                ),
                                blockOnVerdicts: Type.Optional(
                                  Type.Array(Type.String({ minLength: 1, maxLength: 32 }), {
                                    minItems: 1,
                                    maxItems: MAX_WORKFLOW_BLOCK_ON_VERDICTS,
                                  }),
                                ),
                              },
                              { additionalProperties: false },
                            ),
                            { minItems: 1, maxItems: MAX_STAGES_PER_LANE },
                          ),
                        },
                        { additionalProperties: false },
                      ),
                      { minItems: 1, maxItems: MAX_WORKFLOW_LANES },
                    ),
                  },
                  {
                    additionalProperties: false,
                    description: 'Required when action is "run_pipeline".',
                  },
                ),
              ),
            }
          : {}),
        ...(workflowScriptsDeclared
          ? {
              workflow: Type.Optional(
                Type.Object(
                  {
                    script: Type.Optional(
                      Type.String({
                        minLength: 1,
                        maxLength: MAX_WORKFLOW_SCRIPT_BYTES,
                        description:
                          "Ad-hoc sandboxed JS async body (<= 64 KiB; no import/export/eval/Function/nested async; runs.host forbidden).",
                      }),
                    ),
                    resource: Type.Optional(
                      Type.String({
                        minLength: 1,
                        maxLength: 64,
                        description:
                          'Built-in named resource ("parallel", "review-loop", "verify-and-fix") or project .aiden/workflows/<name>.mjs resource.',
                      }),
                    ),
                    label: Type.Optional(
                      Type.String({
                        minLength: 1,
                        maxLength: MAX_SUBAGENT_LABEL_CHARS,
                        pattern: SUBAGENT_SAFE_LABEL_PATTERN,
                      }),
                    ),
                    args: Type.Optional(
                      Type.Object(
                        {},
                        {
                          additionalProperties: true,
                          description:
                            "Plain JSON args object (<= 16 KiB, <= 16 fields, <= 64 items, depth <= 8).",
                        },
                      ),
                    ),
                    isolation: Type.Optional(Type.String({ enum: [...WORKFLOW_ISOLATION_MODES] })),
                    capabilities: Type.Optional(capabilities),
                    ...(workflowResumeDeclared
                      ? {
                          reuseFrom: Type.Optional(
                            Type.String({
                              minLength: 1,
                              maxLength: MAX_SUBAGENT_WORKFLOW_ID_CHARS,
                              description:
                                "Optional prior workflow ID in this same chat and workspace whose verified completed steps may be reused.",
                            }),
                          ),
                        }
                      : {}),
                  },
                  {
                    additionalProperties: false,
                    description: 'Required when action is "run_workflow" or "validate_workflow".',
                  },
                ),
              ),
            }
          : {}),
        ...(workflowResumeDeclared
          ? {
              workflowId: Type.Optional(
                Type.String({
                  minLength: 1,
                  maxLength: MAX_SUBAGENT_WORKFLOW_ID_CHARS,
                  description: 'Target workflow ID for action "resume_workflow".',
                }),
              ),
            }
          : {}),
      },
      { additionalProperties: false },
    ),
    executionMode: "sequential",
    execute: async (_toolCallId, params, signal) => {
      if (isRecord(params) && params.action === "list") {
        // Reads host inventories only; nothing launches.
        const [customAgents, liveMcpInventory, liveMcpMutationInventory, helpers] =
          await Promise.all([
            customAgentsDeclared
              ? supervisor.listCustomAgents?.().catch(() => [])
              : Promise.resolve(undefined),
            declaration.listMcpInventory
              ? declaration.listMcpInventory(signal)
              : Promise.resolve(mcpInventory),
            declaration.listMcpMutationInventory
              ? declaration.listMcpMutationInventory(signal)
              : Promise.resolve(mcpMutationInventory),
            declaration.listHelpers ? declaration.listHelpers() : Promise.resolve(undefined),
          ]);
        return textResult(
          JSON.stringify({
            ...subagentToolInventory(
              liveMcpInventory,
              liveMcpMutationInventory,
              modelOptions,
              customAgents,
            ),
            ...(helpers !== undefined ? { helpers } : {}),
          }),
        );
      }
      if (isRecord(params) && params.action === "run_pipeline") {
        if (!pipelinesDeclared || !supervisor.runPipeline) {
          throw new Error('Subagent action "run_pipeline" is unavailable in this context.');
        }
        const callRecord = snapshotExactPlainRecord(params, ["action", "pipeline"]);
        if (!callRecord) {
          throw new Error(
            'Subagent action "run_pipeline" accepts only exact fields "action" and "pipeline".',
          );
        }
        const parsedPipeline = parseSubagentPipelineRequest(callRecord.pipeline, {
          allowPipelines: pipelinesDeclared,
          allowExecution: false,
          defaultExecution: "foreground",
          allowStructuredOutput: structuredOutputDeclared,
          allowAcceptanceGates: acceptanceGatesDeclared,
          allowCustomAgents: customAgentsDeclared,
          allowForkMode: forkModeDeclared,
          allowWorkflowResume: workflowResumeDeclared,
        });
        return textResult(await supervisor.runPipeline(parsedPipeline, signal));
      }
      if (isRecord(params) && params.action === "resume_workflow") {
        if (!workflowResumeDeclared || !supervisor.resumeWorkflow) {
          throw new Error('Subagent action "resume_workflow" is unavailable in this context.');
        }
        const callRecord = snapshotExactPlainRecord(params, ["action", "workflowId"]);
        if (
          !callRecord ||
          typeof callRecord.workflowId !== "string" ||
          callRecord.workflowId.length === 0 ||
          callRecord.workflowId.length > MAX_SUBAGENT_WORKFLOW_ID_CHARS ||
          !isSafeSubagentIdentifier(callRecord.workflowId)
        ) {
          throw new Error(
            'Subagent action "resume_workflow" requires exact fields "action" and a valid "workflowId".',
          );
        }
        return textResult(await supervisor.resumeWorkflow(callRecord.workflowId, signal));
      }
      if (
        isRecord(params) &&
        (params.action === "run_workflow" || params.action === "validate_workflow")
      ) {
        const isDryValidate = params.action === "validate_workflow";
        if (
          !workflowScriptsDeclared ||
          (isDryValidate ? !supervisor.validateWorkflow : !supervisor.runWorkflow)
        ) {
          throw new Error(`Subagent action "${params.action}" is unavailable in this context.`);
        }
        const callRecord = snapshotExactPlainRecord(params, ["action", "workflow"]);
        if (!callRecord) {
          throw new Error(
            `Subagent action "${params.action}" accepts only exact fields "action" and "workflow".`,
          );
        }
        const parsedWorkflow = parseWorkflowScriptRequest(callRecord.workflow, {
          allowWorkflowScripts: workflowScriptsDeclared,
          allowStructuredOutput: structuredOutputDeclared,
          allowAcceptanceGates: acceptanceGatesDeclared,
          allowCustomAgents: customAgentsDeclared,
          allowWorkflowResume: workflowResumeDeclared,
        });
        if (isDryValidate) {
          return textResult(await supervisor.validateWorkflow!(parsedWorkflow));
        }
        return textResult(await supervisor.runWorkflow!(parsedWorkflow, signal));
      }
      if (isRecord(params) && isSubagentManagementToolActionName(params.action)) {
        if (!backgroundDeclared || !supervisor.manage) {
          throw new Error(
            `Subagent action "${params.action}" is unavailable when background subagents are disabled.`,
          );
        }
        const parsed = parseSubagentManagementToolAction(params);
        return textResult(await supervisor.manage(parsed, signal));
      }
      return textResult(
        declaration.chatBatch
          ? await declaration.chatBatch.run(
              _toolCallId,
              isRecord(params) &&
                Array.isArray(params.tasks) &&
                params.tasks.length === 1 &&
                isRecord(params.tasks[0]) &&
                typeof params.tasks[0].previousRunId === "string",
              (scope, renewed) => supervisor.execute(params, scope, renewed),
              signal,
            )
          : await supervisor.execute(params, signal),
      );
    },
  };
}
