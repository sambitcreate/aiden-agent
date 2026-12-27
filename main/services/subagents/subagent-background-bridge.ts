// Electron-free bridge for background-by-default subagent launches and
// management actions (`status | wait | stop | steer | retry | resume | detach`).
// Shared by Desktop (`main/services/llm-client.ts`) and `aiden serve`
// (`packages/cli`).

import { randomUUID } from "node:crypto";
import type { ThinkingLevel } from "@earendil-works/pi-agent-core";
import { isAcpHarnessProvider } from "../../../renderer/shared/acp-harness.js";
import { fenceAsData } from "../../../renderer/shared/agent-notices.js";
import type {
  CompactionEngine,
  CompactionModelOverrides,
} from "../../../renderer/shared/compaction.js";
import { MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS } from "../../../renderer/shared/subagent-escalations.js";
import {
  isSafeSubagentIdentifier,
  isSubagentRunStateTerminal,
  type SubagentRunSnapshotV2,
  type SubagentWorktreeSummary,
} from "../../../renderer/shared/subagent-runs.js";
import { isGenerationThinkingLevel } from "../../../renderer/shared/generation-thinking.js";
import { sanitizeSubagentSnapshotText } from "../../../renderer/shared/subagent-safe-text.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { Workspace, WorkspacePermission } from "../types.js";
import type { WorkspaceOperationRegistry } from "../workspace-operation-registry.js";
import { SubagentApprovalLedgerV2, SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS } from "./approval-v2.js";
import {
  createSubagentAuthorityV2,
  resolveSubagentCapabilitiesV2,
  type SubagentAuthorityV2,
  type SubagentCapabilitySetV2,
  type SubagentMcpScopeV2,
} from "./authority-v2.js";
import type { BackgroundSubagentRunV2 } from "./background-lifecycle-v2.js";
import type { BackgroundSubagentNotices } from "./background-subagent-notices.js";
import type {
  BackgroundSubagentNeedsAttentionHooksV2,
  BackgroundSubagentRuntimeV2,
} from "./background-subagent-runtime-core.js";
import type { SubagentReadToolName } from "./capability-profile.js";
import {
  effectiveSubagentTaskCapabilities,
  MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
  MAX_SUBAGENT_SUMMARY_CHARS,
  MAX_SUBAGENT_TASK_CHARS,
  MAX_SUBAGENT_WAIT_TIMEOUT_MS,
  type SubagentManagementToolAction,
  type SubagentTaskRequest,
  type SubagentTaskResult,
  type SubagentToolRequest,
} from "./contracts.js";
import { createFreshSubagentContext } from "./forked-context.js";
import { SubagentNetworkBudgetV2 } from "./network-budget-v2.js";
import { createSubagentOutboundApprovalBrokerV2 } from "./outbound-approval-v2.js";
import { resolveRequestedSubagentCapabilitiesV2 } from "./request-capabilities-v2.js";
import { scheduledProviderFingerprint } from "../schedule-provider-binding.js";
import {
  MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
  MAX_SUBAGENT_CHILD_TOOL_CALLS,
  MAX_SUBAGENT_CHILD_TURNS,
} from "./subagent-child-policy.js";
import type { SubagentRunIdentity } from "./subagent-event-projector.js";
import {
  prepareHybridBackgroundRunGrants,
  wrapBackgroundNeedsAttentionApproval,
  type SubagentApprovalRequester,
} from "./subagent-hybrid-approvals.js";
import {
  createSubagentMcpMutationBrokerV2,
  type SubagentMcpMutationHostV2,
} from "./subagent-mcp-mutation.js";
import type { SubagentChildModelResolver } from "./subagent-model-runtime.js";
import type { SubagentRunStoreDispatcher } from "./subagent-run-store-dispatcher.js";
import type { SubagentRuntimeTransform } from "./subagent-runtime-authority.js";
import { createSubagentShellBrokerV2 } from "./subagent-shell.js";
import {
  createSubagentWorkspaceWriteApprovalBrokerV2,
  subagentWorkspaceRevisionV2,
} from "./subagent-workspace-write.js";
import {
  decideSubagentWorktreeIsolation,
  type SubagentWorktreeAllocationResult,
  type SubagentWorktreeManager,
} from "./subagent-worktree-manager.js";
import {
  subagentAcceptanceGatesEnabled,
  subagentCustomAgentsEnabled,
  subagentStructuredOutputEnabled,
} from "./feature-flag.js";
import {
  applyCustomAgentNarrowing,
  type CustomAgentNarrowedExecution,
} from "./agent-definition-core.js";
import type { ResolvedApprovedCustomSubagent } from "./agent-discovery.js";
import { subagentOutputSchemaDigest } from "./subagent-structured-output.js";
import type { SubagentAcceptanceSpec } from "./subagent-acceptance-core.js";
import { createHash } from "node:crypto";

const MAX_PRIOR_TRANSCRIPT_SEED_CHARS = 3_600;
const DEFAULT_BACKGROUND_DEADLINE_MS = 10 * 60_000;
const SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER = 4;
const MAX_SUBAGENT_CUMULATIVE_TOKENS = 10_000_000;

function fingerprint(value: unknown): string {
  return createHash("sha256").update(JSON.stringify(value)).digest("hex");
}

function modelFingerprint(runtime: ResolvedModelRuntime): string {
  return fingerprint({
    provider: runtime.model.provider,
    id: runtime.model.id,
    api: runtime.model.api,
    baseUrl: runtime.model.baseUrl,
  });
}

function cumulativeTokenBudget(contextWindow: number | undefined): number {
  const perRequest =
    Number.isSafeInteger(contextWindow) && (contextWindow ?? 0) > 0 ? contextWindow! : 1_000_000;
  return Math.min(
    MAX_SUBAGENT_CUMULATIVE_TOKENS,
    perRequest * SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER,
  );
}

function clipText(text: string, maxChars: number): { text: string; truncated: boolean } {
  const chars = Array.from(text);
  if (chars.length <= maxChars) return { text, truncated: false };
  return { text: chars.slice(0, maxChars).join(""), truncated: true };
}

function safeTaskPreview(task: string): string {
  const cleaned = sanitizeSubagentSnapshotText(task)
    .replace(/[\r\n]+/gu, " ")
    .trim();
  const clipped = clipText(cleaned || "Background task", 240);
  return clipped.text;
}

export interface DetachableForegroundSubagentRun {
  readonly runId: string;
  readonly groupId: string;
  readonly authority: SubagentAuthorityV2;
  readonly task: SubagentTaskRequest;
  readonly runtime: ResolvedModelRuntime;
  readonly thinkingLevel: ThinkingLevel;
  readonly workspaceRoot: string;
  readonly hasAllocatedWorktree: boolean;
  readonly worktreeSummary?: SubagentWorktreeSummary;
  /** Approved custom Markdown agent metadata preserved across foreground -> background detach. */
  readonly customAgent?: {
    readonly name: string;
    readonly promptBody: string;
    readonly digest: string;
  };
  /** Validated refinement overlay and memory prompt preserved across foreground -> background detach (Slice C2). */
  readonly agentRefinement?: import("./subagent-child-runner.js").RunSubagentChildInput["agentRefinement"];
  readonly agentMemoryPrompt?: import("./subagent-child-runner.js").RunSubagentChildInput["agentMemoryPrompt"];
  /** Live foreground Watchdog controller shared across foreground -> background detach so tracker state persists. */
  readonly watchdogController?: import("./watchdog/subagent-watchdog-runner.js").SubagentWatchdogController;
  /** True when Ask mode writer already holds upfront run grants for all active writer lanes. */
  readonly hasUpfrontBackgroundGrants: boolean;
  readonly waitForResult: (signal: AbortSignal) => Promise<SubagentTaskResult>;
  readonly steer?: (instruction: string) => void;
  readonly cancel: (reason?: Error) => void;
  /** Called once background adoption succeeds so foreground wait settles cleanly without cancelling the child. */
  readonly markDetached: (detachedRunId: string) => void;
}

export interface SubagentBackgroundBridgeInput {
  readonly store?: SubagentRunStoreDispatcher;
  readonly generationId: string;
  readonly chatId: string;
  readonly workspace: Workspace;
  readonly runtime: ResolvedModelRuntime;
  readonly thinkingLevel: ThinkingLevel;
  readonly ownerDocumentId: string;
  readonly getOwnerDocumentId?: () => string;
  readonly permission: WorkspacePermission;
  readonly generationPermission?: WorkspacePermission | "read-only";
  readonly inheritedCeiling: readonly SubagentReadToolName[];
  readonly writeEnabled?: boolean;
  readonly fileMutatorBinary?: string;
  readonly webEnabled?: boolean;
  readonly shellEnabled?: boolean;
  readonly shellBinary?: string;
  readonly mcpInventory?: readonly SubagentMcpScopeV2[];
  readonly resolveMcpInventory?: (signal?: AbortSignal) => Promise<readonly SubagentMcpScopeV2[]>;
  readonly mcpMutationsEnabled?: boolean;
  readonly mcpMutationHost?: SubagentMcpMutationHostV2;
  readonly compactionEngine?: CompactionEngine;
  readonly compactionModelOverrides?: CompactionModelOverrides;
  readonly transformRuntime?: SubagentRuntimeTransform;
  readonly selectChildModel?: SubagentChildModelResolver<ResolvedModelRuntime>;
  readonly responseModelVerification?: import("./subagent-child-runner.js").RunSubagentChildInput["responseModelVerification"];
  readonly lspPrepassEnabled?: boolean;
  readonly createWatchdogController?: import("./background-subagent-runtime-core.js").BackgroundSubagentExecutionContextV2["createWatchdogController"];
  readonly requestApproval?: SubagentApprovalRequester;
  readonly currentWorkspace?: (workspaceId: string) => Promise<Workspace | undefined>;
  /** Returns true when a foreground run currently has a pending `contact_supervisor` escalation. */
  readonly hasPendingEscalation?: (
    scope: { chatId: string; workspaceId: string },
    runId: string,
  ) => boolean;
  readonly validateWorkspace?: (workspace: Workspace) => Promise<void>;
  readonly chatExists?: (chatId: string) => Promise<boolean>;
  readonly workspaceOperationRegistry?: WorkspaceOperationRegistry;
  readonly backgroundRuntime: BackgroundSubagentRuntimeV2;
  readonly worktreeManager?: SubagentWorktreeManager;
  readonly notices?: BackgroundSubagentNotices;
  readonly isBackgroundEnabled?: () => boolean;
  readonly isWorktreeEnabled?: () => boolean;
  readonly resolveCustomAgent?: (
    agentName: string,
    workspaceRoot: string,
  ) => Promise<ResolvedApprovedCustomSubagent>;
  readonly resolveAgentProfileContext?: (params: {
    readonly agentName: string;
    readonly source: "builtin" | "user" | "project";
    readonly customAgentMemoryEnabled: boolean;
    readonly workspaceWriteAuthorized: boolean;
    readonly depth: number;
  }) => Promise<
    | {
        readonly agentRefinement?: import("./subagent-child-runner.js").RunSubagentChildInput["agentRefinement"];
        readonly agentMemoryPrompt?: import("./subagent-child-runner.js").RunSubagentChildInput["agentMemoryPrompt"];
        readonly createAgentMemoryTool?: import("./subagent-child-runner.js").RunSubagentChildInput["createAgentMemoryTool"];
      }
    | undefined
  >;
  readonly readPriorTranscript?: (runId: string) => Promise<string | undefined>;
  readonly stopRun?: (
    scope: { chatId: string; workspaceId: string },
    runId: string,
  ) => Promise<{ snapshot: SubagentRunSnapshotV2; changed: boolean } | undefined>;
  readonly steerRun?: (
    scope: { chatId: string; workspaceId: string },
    runId: string,
    instruction: string,
  ) => Promise<{ snapshot: SubagentRunSnapshotV2 }>;
  readonly detachForegroundRun?: (runId: string) => DetachableForegroundSubagentRun | undefined;
  readonly detachRuntimeChild?: (
    scope: { readonly chatId: string; readonly workspaceId: string },
    runId: string,
  ) => boolean;
  readonly reattachRuntimeChild?: (
    scope: { readonly chatId: string; readonly workspaceId: string },
    runId: string,
  ) => boolean;
  readonly now?: () => number;
  readonly randomUUID?: () => string;
}

function formatWorktreeInfo(wt: SubagentWorktreeSummary): string {
  const parts = [
    `branch=${wt.branch}`,
    `disposition=${wt.disposition}`,
    `changedFiles=${wt.changedFileCount}`,
    `aheadCommits=${wt.aheadCommitCount}`,
  ];
  if (wt.statLine) parts.push(`stat=${wt.statLine}`);
  return parts.join(", ");
}

function formatRunStatusBlock(run: BackgroundSubagentRunV2): string {
  const snap = run.snapshot;
  const label =
    sanitizeSubagentSnapshotText(snap.label)
      .replace(/[\r\n]+/gu, " ")
      .trim() || snap.role;
  const lines = [
    `- **${label}** (runId: \`${snap.runId}\`, groupId: \`${run.groupId ?? snap.groupId}\`, role: ${snap.role}, execution: ${snap.execution}, state: ${snap.state})`,
    `  Activity: ${sanitizeSubagentSnapshotText(snap.activity ?? "")}`,
  ];
  if (run.structuredOutputStatus !== undefined) {
    lines.push(`  Structured output: ${run.structuredOutputStatus}`);
  }
  if (run.acceptanceStatus !== undefined) {
    lines.push(`  Acceptance: ${run.acceptanceStatus}`);
  }
  if (snap.worktreeSummary) {
    lines.push(`  Worktree: ${formatWorktreeInfo(snap.worktreeSummary)}`);
    if (snap.worktreeSummary.changedFiles.length > 0) {
      lines.push(
        `  Changed files: ${snap.worktreeSummary.changedFiles.join(", ")}${snap.worktreeSummary.truncated ? " (truncated)" : ""}`,
      );
    }
  }
  if (isSubagentRunStateTerminal(snap.state)) {
    const rawReport = run.terminalReport ?? snap.terminalMarkdown ?? snap.error;
    if (rawReport) {
      const sanitized = sanitizeSubagentSnapshotText(rawReport).trim();
      if (sanitized) {
        const clipped = clipText(sanitized, MAX_SUBAGENT_SUMMARY_CHARS);
        lines.push(
          fenceAsData(
            `Report from ${label}${clipped.truncated || run.reportTruncated ? " (truncated)" : ""}`,
            clipped.text,
          ),
        );
      }
    }
  }
  return lines.join("\n");
}

export function createSubagentBackgroundBridge(input: SubagentBackgroundBridgeInput) {
  const now = input.now ?? Date.now;
  const allocateUuid = input.randomUUID ?? randomUUID;
  const isBackgroundEnabled = input.isBackgroundEnabled ?? (() => true);
  const isWorktreeEnabled = input.isWorktreeEnabled ?? (() => true);
  const scope = { chatId: input.chatId, workspaceId: input.workspace.id };
  const networkBudgets = new SubagentNetworkBudgetV2();

  const safeId = (prefix: string): string => {
    for (let attempt = 0; attempt < 128; attempt += 1) {
      const candidate = `${prefix}-${allocateUuid()}`;
      if (isSafeSubagentIdentifier(candidate)) return candidate;
    }
    throw new Error(`Could not allocate a safe subagent ${prefix} identifier.`);
  };

  const readOnlyGeneration = input.generationPermission === "read-only";
  const resolveEffectivePermission = (liveWorkspace: Workspace): WorkspacePermission => {
    const base = liveWorkspace.permission;
    const gen = input.generationPermission;
    if (base === "none" || gen === "none") return "none";
    if (gen === "read-only") return "ask";
    if (base === "ask" || gen === "ask") return "ask";
    return "full";
  };

  const ensureLiveWorkspaceAndChat = async (): Promise<Workspace> => {
    if (input.chatExists) {
      const exists = await input.chatExists(input.chatId);
      if (!exists) {
        throw new Error("This chat is no longer available for background subagents.");
      }
    }
    if (input.currentWorkspace) {
      const current = await input.currentWorkspace(input.workspace.id);
      if (!current) {
        throw new Error("The workspace for this chat is no longer available.");
      }
      if (input.validateWorkspace) {
        await input.validateWorkspace(current);
      }
      return current;
    }
    return input.workspace;
  };

  async function launchResolvedTasks(params: {
    readonly groupId: string;
    readonly tasks: readonly SubagentTaskRequest[];
    readonly requestCapabilities?: SubagentToolRequest["capabilities"];
    readonly identities: readonly SubagentRunIdentity[];
    readonly retryOfRunId?: string;
    readonly resumedFromRunId?: string;
    readonly expectedCustomAgentDigest?: string;
    readonly signal?: AbortSignal;
  }): Promise<{
    readonly launched: Array<{
      readonly runId: string;
      readonly label: string;
      readonly role: SubagentTaskRequest["role"];
      readonly snapshot: SubagentRunSnapshotV2;
      readonly worktreeSummary?: SubagentWorktreeSummary;
      readonly warning?: string;
    }>;
  }> {
    if (!isBackgroundEnabled()) {
      throw new Error("Background subagents are disabled.");
    }
    if (params.signal?.aborted) {
      throw params.signal.reason instanceof Error
        ? params.signal.reason
        : new Error("Parent generation cancelled.");
    }

    const liveWorkspace = await ensureLiveWorkspaceAndChat();
    const effectivePermission = resolveEffectivePermission(liveWorkspace);

    const needsMcpInventory =
      (params.requestCapabilities?.mcp?.length ?? 0) > 0 ||
      (params.requestCapabilities?.mcpMutations?.length ?? 0) > 0 ||
      params.tasks.some(
        (task) =>
          (task.capabilities?.mcp?.length ?? 0) > 0 ||
          (task.capabilities?.mcpMutations?.length ?? 0) > 0,
      );
    const resolvedMcpInventory =
      needsMcpInventory && input.resolveMcpInventory
        ? await input.resolveMcpInventory(params.signal)
        : (input.mcpInventory ?? []);
    const availableMcpInventory = resolvedMcpInventory.flatMap((mcpScope) => {
      const tools = mcpScope.tools.filter(
        (tool) => tool.effect === "read" || input.mcpMutationsEnabled === true,
      );
      return tools.length > 0 ? [{ ...mcpScope, tools }] : [];
    });

    const batchConcurrentWriters = params.tasks.reduce((count, task) => {
      const reqCaps = effectiveSubagentTaskCapabilities(
        { capabilities: params.requestCapabilities },
        task,
      );
      return (
        count +
        (task.role === "implementer" || reqCaps.workspaceWrite === true || reqCaps.shell === true
          ? 1
          : 0)
      );
    }, 0);

    const allocatedWorktrees = new Map<string, SubagentWorktreeAllocationResult>();
    const launchedRunIds = new Set<string>();
    const preparedLaunches: Array<{
      readonly identity: SubagentRunIdentity;
      readonly task: SubagentTaskRequest;
      readonly authority: SubagentAuthorityV2;
      readonly snapshot: SubagentRunSnapshotV2;
      readonly childRuntime: ResolvedModelRuntime;
      readonly childThinking: ThinkingLevel;
      readonly allocated?: SubagentWorktreeAllocationResult;
      readonly warning?: string;
      readonly effectiveWorkspace: Workspace;
      readonly effectiveRoot: string;
      readonly runGrants: Awaited<ReturnType<typeof prepareHybridBackgroundRunGrants>>;
      readonly customAgent?: {
        readonly resolved: ResolvedApprovedCustomSubagent;
        readonly narrowed: CustomAgentNarrowedExecution;
      };
    }> = [];

    const freshContext = createFreshSubagentContext({
      chatId: input.chatId,
      generationId: input.generationId,
    });

    try {
      const needsGitProbe =
        Boolean(input.worktreeManager && liveWorkspace.folderPath) &&
        params.tasks.some((task) => {
          const reqCaps = effectiveSubagentTaskCapabilities(
            { capabilities: params.requestCapabilities },
            task,
          );
          const isWriter =
            task.role === "implementer" ||
            reqCaps.workspaceWrite === true ||
            reqCaps.shell === true;
          return task.worktree?.mode === "isolated" || (isWriter && task.worktree?.mode !== "none");
        });
      const isGitRepo =
        needsGitProbe && input.worktreeManager && liveWorkspace.folderPath
          ? await input.worktreeManager.isGitRepository(liveWorkspace.folderPath)
          : false;

      for (let index = 0; index < params.tasks.length; index += 1) {
        let task = params.tasks[index]!;
        const identity = params.identities[index]!;
        const callerOmittedCapabilities = task.capabilities === undefined;
        let resolvedCustom:
          | {
              readonly resolved: ResolvedApprovedCustomSubagent;
              readonly narrowed: CustomAgentNarrowedExecution;
            }
          | undefined;
        if (task.agent !== undefined) {
          if (!subagentCustomAgentsEnabled() || !input.resolveCustomAgent) {
            throw new Error("Custom subagents are unavailable for this run.");
          }
          const resolved = await input.resolveCustomAgent(
            task.agent,
            liveWorkspace.folderPath ?? input.workspace.folderPath ?? "",
          );
          if (
            params.expectedCustomAgentDigest !== undefined &&
            resolved.definition.digest !== params.expectedCustomAgentDigest
          ) {
            throw new Error(
              `Cannot re-run custom agent "${task.agent}" because its definition changed on disk. Launch a fresh run after reviewing the updated agent.`,
            );
          }
          const narrowed = applyCustomAgentNarrowing({
            definition: resolved.definition,
            requestedRole: task.role,
            requestedCapabilities: effectiveSubagentTaskCapabilities(
              { capabilities: params.requestCapabilities },
              task,
            ),
            inheritedReadCeiling: input.inheritedCeiling,
            requestedMaxTurns: task.maxTurns,
            defaultMaxTurns: 24,
            requestedModel: task.model,
            requestedEffort: task.effort,
          });
          resolvedCustom = { resolved, narrowed };
          task = {
            ...task,
            role: narrowed.role,
            capabilities: narrowed.capabilities,
            ...(task.maxTurns !== undefined || resolved.definition.maxTurns !== undefined
              ? { maxTurns: narrowed.maxTurns }
              : {}),
            ...(narrowed.model !== undefined ? { model: narrowed.model } : {}),
            ...(narrowed.effort !== undefined ? { effort: narrowed.effort } : {}),
            agent: resolved.definition.name,
          };
        }
        const requestedCaps = effectiveSubagentTaskCapabilities(
          { capabilities: params.requestCapabilities },
          task,
        );
        if (requestedCaps.delegate === true) {
          throw new Error(
            'Background subagents cannot delegate nested subagents; pass execution: "foreground" or omit delegate.',
          );
        }

        const implicitImplementerBase =
          task.role === "implementer" &&
          callerOmittedCapabilities &&
          requestedCaps.workspaceRead &&
          !requestedCaps.web &&
          requestedCaps.mcp.length === 0 &&
          (requestedCaps.mcpMutations?.length ?? 0) === 0;
        const implicitImplementerWrite =
          implicitImplementerBase &&
          resolvedCustom?.resolved.definition.capabilities?.workspaceWrite !== true;
        const implicitImplementerShell =
          implicitImplementerBase &&
          resolvedCustom?.resolved.definition.capabilities?.shell !== true;
        const writeAllowed =
          !readOnlyGeneration &&
          input.writeEnabled === true &&
          (effectivePermission === "ask" || effectivePermission === "full");
        const shellAllowed =
          !readOnlyGeneration &&
          input.shellEnabled === true &&
          Boolean(input.shellBinary) &&
          (effectivePermission === "ask" || effectivePermission === "full");
        const effectiveRequestedCaps = {
          ...requestedCaps,
          workspaceWrite:
            requestedCaps.workspaceWrite === true && (!implicitImplementerWrite || writeAllowed),
          shell: requestedCaps.shell === true && (!implicitImplementerShell || shellAllowed),
        };
        if (effectiveRequestedCaps.workspaceWrite && !writeAllowed) {
          throw new Error("Requested subagent workspace-write capability is unavailable.");
        }
        if (effectiveRequestedCaps.shell && !shellAllowed) {
          throw new Error("Requested subagent shell capability is unavailable.");
        }
        if (effectiveRequestedCaps.web && input.webEnabled !== true) {
          throw new Error("Requested subagent web capability is unavailable.");
        }
        if (
          (effectiveRequestedCaps.mcpMutations?.length ?? 0) > 0 &&
          (input.mcpMutationsEnabled !== true || !input.mcpMutationHost)
        ) {
          throw new Error("Requested subagent MCP mutation capability is unavailable.");
        }

        if (!input.selectChildModel && (task.model !== undefined || task.effort !== undefined)) {
          throw new Error(
            "Subagent model and effort overrides are not available for this response; omit them to use the current model.",
          );
        }
        const resolvedModel = input.selectChildModel
          ? await input.selectChildModel(
              {
                role: task.role,
                ...(task.agent === undefined ? {} : { customAgentName: task.agent }),
                ...(task.model === undefined ? {} : { model: task.model }),
                ...(task.effort === undefined ? {} : { effort: task.effort }),
              },
              params.signal ?? new AbortController().signal,
            )
          : undefined;
        const childRuntime = resolvedModel?.runtime ?? input.runtime;
        const childThinking = resolvedModel?.selection.effort ?? input.thinkingLevel;
        if (isAcpHarnessProvider(childRuntime.provider.id)) {
          throw new Error("ACP harness providers cannot run background subagents.");
        }

        const isolation = decideSubagentWorktreeIsolation({
          execution: "background",
          role: task.role,
          capabilities: {
            workspaceWrite: effectiveRequestedCaps.workspaceWrite,
            shell: effectiveRequestedCaps.shell,
          },
          batchConcurrentWriters,
          requestedMode: task.worktree?.mode,
          isGitRepo,
          worktreeEnabled: isWorktreeEnabled(),
        });

        let allocated: SubagentWorktreeAllocationResult | undefined;
        if (isolation.mode === "isolated") {
          if (!input.worktreeManager) {
            throw new Error("Subagent worktree management is unavailable.");
          }
          allocated = await input.worktreeManager.allocateForRun({
            runId: identity.runId,
            chatId: input.chatId,
            workspace: liveWorkspace,
            signal: params.signal,
          });
          allocatedWorktrees.set(identity.runId, allocated);
        }

        const effectiveWorkspace = allocated?.effectiveWorkspace ?? liveWorkspace;
        const effectiveRoot = allocated?.worktreeRoot ?? liveWorkspace.folderPath ?? "";
        const exactRequested = resolveRequestedSubagentCapabilitiesV2(
          effectiveRequestedCaps,
          availableMcpInventory,
        );
        const allowWrite =
          !readOnlyGeneration &&
          input.writeEnabled === true &&
          (effectivePermission === "ask" || effectivePermission === "full") &&
          Boolean(effectiveRoot);
        const allowShell =
          !readOnlyGeneration &&
          input.shellEnabled === true &&
          Boolean(input.shellBinary) &&
          (effectivePermission === "ask" || effectivePermission === "full") &&
          Boolean(effectiveRoot);
        const parentCeiling: SubagentCapabilitySetV2 = {
          workspaceRead: effectivePermission !== "none" && Boolean(effectiveRoot),
          workspaceWrite: allowWrite,
          shell: allowShell,
          web: input.webEnabled === true,
          delegation: false,
          mcp: availableMcpInventory,
        };
        const grantedCapabilities = resolveSubagentCapabilitiesV2({
          requested: exactRequested,
          root: parentCeiling,
          parent: parentCeiling,
          role: parentCeiling,
          userGrant: parentCeiling,
          rollout: {
            background: true,
            fork: false,
            workspaceWrite: allowWrite,
            shell: allowShell,
            web: input.webEnabled === true,
            mcp: availableMcpInventory.length > 0,
            delegation: false,
          },
          workspacePermission: effectivePermission,
          workspaceEgressApproval:
            typeof input.requestApproval === "function" ? "per_call" : "unavailable",
        });
        const issuedAt = now();
        const deadlineMs = DEFAULT_BACKGROUND_DEADLINE_MS;
        const authority = createSubagentAuthorityV2({
          grantId: safeId("grant"),
          treeRootId: identity.runId,
          runId: identity.runId,
          authorityRevision: 1,
          generationId: input.generationId,
          chatId: input.chatId,
          workspaceId: liveWorkspace.id,
          workspaceRevision: subagentWorkspaceRevisionV2(effectiveWorkspace),
          ownerDocumentId: input.getOwnerDocumentId?.() ?? input.ownerDocumentId,
          providerFingerprint: scheduledProviderFingerprint(childRuntime.provider),
          modelFingerprint: modelFingerprint(childRuntime),
          execution: "background",
          thinkingLevel: childThinking,
          context: "fresh",
          contextRevision: freshContext.revisionHash,
          depth: 1,
          capabilities: grantedCapabilities,
          budgets: {
            maxDepth: 2,
            maxLaunches: MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
            maxActive: 4,
            maxQueued: 32,
            maxTokens: cumulativeTokenBudget(childRuntime.model.contextWindow),
            maxToolCalls: MAX_SUBAGENT_CHILD_TOOL_CALLS,
            maxTurns: task.maxTurns ?? MAX_SUBAGENT_CHILD_TURNS,
            maxOutputChars: MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
            maxNetworkOperations: 16,
            deadlineMs,
          },
          // Include bounded escalation pause headroom so resuming from up to
          // 3 x 30-min `needs_attention` waits does not prematurely expire tools.
          expiresAt: issuedAt + deadlineMs + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
        });

        const runGrants = await prepareHybridBackgroundRunGrants({
          authority,
          workspace: effectiveWorkspace,
          effectivePermission,
          childLabel: task.label,
          requestApproval: input.requestApproval,
          runSignal: params.signal,
          now,
        });

        const snapshot: SubagentRunSnapshotV2 = {
          version: 2,
          runId: identity.runId,
          groupId: params.groupId,
          ...(params.retryOfRunId ? { retryOfRunId: params.retryOfRunId } : {}),
          generationId: input.generationId,
          chatId: input.chatId,
          workspaceId: liveWorkspace.id,
          childId: identity.childId,
          depth: 1,
          execution: "background",
          context: "fresh",
          authorityRevision: authority.authorityRevision,
          role: task.role,
          label: sanitizeSubagentSnapshotText(task.label).trim() || task.role,
          taskPreview: safeTaskPreview(task.task),
          state: "queued",
          activity: "Queued in the background.",
          revision: 1,
          startedAt: issuedAt,
          updatedAt: issuedAt,
          modelId: childRuntime.model.id,
          providerId: childRuntime.provider.id,
          ...(isGenerationThinkingLevel(childThinking) ? { thinkingLevel: childThinking } : {}),
          modelSelection: resolvedModel?.selection.modelSource ?? "inherited",
          turns: 0,
          tools: 0,
          tokens: 0,
          warnings: [],
          ...(allocated ? { worktreeSummary: allocated.summary } : {}),
          ...(resolvedCustom ? { agentName: resolvedCustom.resolved.definition.name } : {}),
        };

        preparedLaunches.push({
          identity,
          task,
          authority,
          snapshot,
          childRuntime,
          childThinking,
          allocated,
          warning: isolation.warning,
          effectiveWorkspace,
          effectiveRoot,
          runGrants,
          ...(resolvedCustom ? { customAgent: resolvedCustom } : {}),
        });
      }

      const launched: Array<{
        readonly runId: string;
        readonly label: string;
        readonly role: SubagentTaskRequest["role"];
        readonly snapshot: SubagentRunSnapshotV2;
        readonly worktreeSummary?: SubagentWorktreeSummary;
        readonly warning?: string;
      }> = [];

      for (const entry of preparedLaunches) {
        const ledger = new SubagentApprovalLedgerV2(now);
        let needsAttentionHooks: BackgroundSubagentNeedsAttentionHooksV2 | undefined;
        const wrappedRequestApproval = input.requestApproval
          ? wrapBackgroundNeedsAttentionApproval({
              requestApproval: input.requestApproval,
              onNeedsAttention: async (activity) => {
                await needsAttentionHooks?.markNeedsAttention(activity);
              },
              onResumed: async () => {
                await needsAttentionHooks?.resumeFromNeedsAttention();
              },
              withoutInferenceLease: async <T>(operation: () => Promise<T>): Promise<T> =>
                needsAttentionHooks
                  ? needsAttentionHooks.withoutInferenceLease(operation)
                  : operation(),
              pauseDeadline: () => {
                needsAttentionHooks?.pauseDeadline();
              },
              resumeDeadline: () => {
                needsAttentionHooks?.resumeDeadline();
              },
              timeoutMs: SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS,
            })
          : undefined;

        const liveWorkspaceForRun = async (workspaceId: string): Promise<Workspace | undefined> => {
          if (!input.currentWorkspace) return entry.effectiveWorkspace;
          const currentParent = await input.currentWorkspace(workspaceId);
          if (!currentParent) return undefined;
          if (!entry.allocated) return currentParent;
          return {
            ...currentParent,
            folderPath: entry.allocated.worktreeRoot,
            managedWorktree: { ...entry.allocated.record.managedWorktree },
          };
        };

        const validateWorkspaceForRun = async (candidate: Workspace): Promise<void> => {
          if (entry.allocated && input.worktreeManager) {
            await input.worktreeManager.validateAllocatedWorktree(candidate);
            if (input.validateWorkspace && input.currentWorkspace) {
              const currentParent = await input.currentWorkspace(candidate.id);
              if (!currentParent) {
                throw new Error("Subagent parent workspace is no longer available.");
              }
              await input.validateWorkspace(currentParent);
            }
            return;
          }
          if (input.validateWorkspace) {
            await input.validateWorkspace(candidate);
          }
        };

        const agentProfileContext = input.resolveAgentProfileContext
          ? await input
              .resolveAgentProfileContext({
                agentName: entry.customAgent?.resolved.definition.name ?? entry.task.role,
                source: entry.customAgent?.resolved.source ?? "builtin",
                customAgentMemoryEnabled:
                  entry.customAgent?.resolved.definition.memory?.enabled === true,
                workspaceWriteAuthorized: entry.authority.capabilities.workspaceWrite === true,
                depth: entry.authority.depth,
              })
              .catch(() => undefined)
          : undefined;

        await input.backgroundRuntime.launch({
          prepared: {
            authority: entry.authority,
            snapshot: entry.snapshot,
            task: entry.task.task,
            groupId: params.groupId,
            ...(params.resumedFromRunId ? { resumedFromRunId: params.resumedFromRunId } : {}),
            ...(entry.task.outputSchema !== undefined
              ? { outputSchemaDigest: subagentOutputSchemaDigest(entry.task.outputSchema) }
              : {}),
            ...(entry.customAgent
              ? {
                  customAgentName: entry.customAgent.resolved.definition.name,
                  customAgentDigest: entry.customAgent.resolved.definition.digest,
                }
              : {}),
          },
          execution: {
            runtime: entry.childRuntime,
            thinkingLevel: entry.childThinking,
            workspaceRoot: entry.effectiveRoot,
            permission: effectivePermission,
            inheritedCeiling: entry.customAgent?.narrowed.readToolCeiling ?? input.inheritedCeiling,
            request: entry.task,
            ...(entry.customAgent
              ? {
                  customAgent: {
                    name: entry.customAgent.resolved.definition.name,
                    promptBody: entry.customAgent.resolved.definition.promptBody,
                    digest: entry.customAgent.resolved.definition.digest,
                  },
                  ...(entry.customAgent.narrowed.allowedWriteTools
                    ? {
                        customAgentAllowedWriteTools: entry.customAgent.narrowed.allowedWriteTools,
                      }
                    : {}),
                }
              : {}),
            ...(agentProfileContext?.agentRefinement
              ? { agentRefinement: agentProfileContext.agentRefinement }
              : {}),
            ...(agentProfileContext?.agentMemoryPrompt
              ? { agentMemoryPrompt: agentProfileContext.agentMemoryPrompt }
              : {}),
            ...(agentProfileContext?.createAgentMemoryTool
              ? { createAgentMemoryTool: agentProfileContext.createAgentMemoryTool }
              : {}),
            compactionEngine: input.compactionEngine,
            compactionModelOverrides: input.compactionModelOverrides,
            transformRuntime: input.transformRuntime,
            ...(input.responseModelVerification
              ? { responseModelVerification: input.responseModelVerification }
              : {}),
            ...(input.lspPrepassEnabled !== undefined
              ? { lspPrepassEnabled: input.lspPrepassEnabled }
              : {}),
            ...(input.createWatchdogController
              ? { createWatchdogController: input.createWatchdogController }
              : {}),
            hasAllocatedWorktree: Boolean(entry.allocated),
            bindNeedsAttentionHooks: (hooks) => {
              needsAttentionHooks = hooks;
            },
            consumeNetworkOperation: (currentAuthority) => networkBudgets.consume(currentAuthority),
            ...(wrappedRequestApproval
              ? {
                  prepareOutboundApproval: (bindings) =>
                    createSubagentOutboundApprovalBrokerV2({
                      ledger,
                      authority: entry.authority,
                      currentAuthority: () => entry.authority,
                      childId: entry.identity.childId,
                      tools: bindings,
                      requestApproval: wrappedRequestApproval,
                      now,
                    }),
                  prepareWorkspaceWriteApproval: (bindings, runSignal) =>
                    createSubagentWorkspaceWriteApprovalBrokerV2({
                      ledger,
                      authority: entry.authority,
                      currentAuthority: () => entry.authority,
                      workspace: entry.effectiveWorkspace,
                      parentPermission: effectivePermission,
                      currentWorkspace: liveWorkspaceForRun,
                      validateWorkspace: validateWorkspaceForRun,
                      workspaceRoot: entry.effectiveRoot,
                      childId: entry.identity.childId,
                      childLabel: entry.task.label,
                      bindings,
                      binary: input.fileMutatorBinary,
                      requestApproval: wrappedRequestApproval,
                      registry: input.workspaceOperationRegistry,
                      implementerRunGrant: entry.task.role === "implementer",
                      preGrantedRunGrant: entry.runGrants.writeRunGrant,
                      runSignal,
                      now,
                    }),
                  ...(input.mcpMutationHost && input.store?.selection === "v2"
                    ? {
                        prepareMcpMutationApproval: (bindings, runSignal) => {
                          const store = input.store!;
                          return createSubagentMcpMutationBrokerV2({
                            ledger,
                            authority: entry.authority,
                            currentAuthority: () => entry.authority,
                            childId: entry.identity.childId,
                            childLabel: entry.task.label,
                            bindings,
                            journal: store,
                            host: input.mcpMutationHost!,
                            consumeNetworkOperation: (current) => networkBudgets.consume(current),
                            requestApproval: wrappedRequestApproval,
                            findPriorUnknownEffect: async (query) => {
                              const effects = await store.listEffectsByChat(query.chatId);
                              return effects.some(
                                (effect) =>
                                  effect.state === "unknown" &&
                                  effect.effectKind === "mcp_mutation" &&
                                  effect.runId === query.runId &&
                                  effect.chatId === query.chatId &&
                                  effect.childId === query.childId &&
                                  effect.toolName === query.agentToolName &&
                                  effect.argumentDigest === query.argumentDigest &&
                                  effect.effectDigest === query.effectDigest,
                              );
                            },
                            runSignal,
                            now,
                            randomUUID: allocateUuid,
                          });
                        },
                      }
                    : {}),
                  ...(input.shellBinary && input.store?.selection === "v2"
                    ? {
                        prepareShellApproval: (bindings, runSignal) => {
                          if (bindings.length !== 1 || bindings[0]?.toolName !== "run_command") {
                            throw new Error("Subagent shell approval is unavailable.");
                          }
                          return createSubagentShellBrokerV2({
                            ledger,
                            authority: entry.authority,
                            currentAuthority: () => entry.authority,
                            workspace: entry.effectiveWorkspace,
                            parentPermission: effectivePermission,
                            currentWorkspace: liveWorkspaceForRun,
                            validateWorkspace: validateWorkspaceForRun,
                            workspaceRoot: entry.effectiveRoot,
                            childId: entry.identity.childId,
                            childLabel: entry.task.label,
                            journal: input.store!,
                            binary: input.shellBinary,
                            requestApproval: wrappedRequestApproval,
                            registry: input.workspaceOperationRegistry,
                            implementerRunGrant: entry.task.role === "implementer",
                            preGrantedRunGrant: entry.runGrants.shellRunGrant,
                            runSignal,
                            now,
                            randomUUID: allocateUuid,
                          });
                        },
                      }
                    : {}),
                }
              : {}),
            ...(input.shellBinary && input.store?.selection === "v2"
              ? {
                  acceptanceHostShell: {
                    workspace: entry.effectiveWorkspace,
                    parentPermission: effectivePermission,
                    ledger,
                    journal: input.store,
                    currentAuthority: () => entry.authority,
                    currentWorkspace: liveWorkspaceForRun,
                    validateWorkspace: validateWorkspaceForRun,
                    requestApproval: wrappedRequestApproval ?? (async () => false),
                    preGrantedShellRunGrant: entry.runGrants.shellRunGrant,
                    binary: input.shellBinary,
                    registry: input.workspaceOperationRegistry,
                    now,
                    randomUUID: allocateUuid,
                  },
                }
              : {}),
          },
        });

        launchedRunIds.add(entry.identity.runId);
        launched.push({
          runId: entry.identity.runId,
          label: entry.snapshot.label,
          role: entry.task.role,
          snapshot: entry.snapshot,
          ...(entry.allocated ? { worktreeSummary: entry.allocated.summary } : {}),
          ...(entry.warning ? { warning: entry.warning } : {}),
        });
      }

      return { launched };
    } catch (error) {
      // Roll back every pre-allocated worktree that never launched.
      for (const [runId] of allocatedWorktrees) {
        if (!launchedRunIds.has(runId) && input.worktreeManager) {
          await input.worktreeManager.rollbackPreLaunch(runId).catch(() => undefined);
        }
      }
      throw error;
    }
  }

  async function scopedChatRuns(): Promise<BackgroundSubagentRunV2[]> {
    const runs = await input.backgroundRuntime.listRunsForChat(input.chatId);
    return runs.filter((run) => run.snapshot.workspaceId === input.workspace.id);
  }

  async function detachForegroundToBackground(runId: string): Promise<{
    readonly sourceSnapshot: SubagentRunSnapshotV2;
    readonly snapshot: SubagentRunSnapshotV2;
    readonly groupId: string;
  }> {
    if (!isBackgroundEnabled()) {
      throw new Error("Background subagent management is disabled.");
    }
    const target = input.detachForegroundRun?.(runId);
    if (!target) {
      throw new Error(
        `No active foreground helper \`${runId}\` is eligible to detach in this chat.`,
      );
    }
    if (input.hasPendingEscalation?.(scope, runId)) {
      throw new Error(
        "Cannot detach this helper while it is waiting for your answer. Answer its question or stop it first.",
      );
    }
    const auth = target.authority;
    if (
      auth.chatId !== input.chatId ||
      auth.workspaceId !== input.workspace.id ||
      auth.depth !== 1 ||
      auth.parentRunId !== undefined ||
      auth.context !== "fresh" ||
      auth.capabilities.delegation === true
    ) {
      throw new Error(
        "Only depth-1, fresh-context, non-delegating foreground helpers in this chat can be detached.",
      );
    }
    if (isAcpHarnessProvider(target.runtime.provider.id)) {
      throw new Error("ACP harness providers cannot be detached to run in the background.");
    }
    const issuedAt = now();
    if (auth.expiresAt <= issuedAt) {
      throw new Error("Cannot detach a foreground helper whose authority has expired.");
    }
    const liveWorkspace = await ensureLiveWorkspaceAndChat();
    const effectivePermission = resolveEffectivePermission(liveWorkspace);
    const isWriter = auth.capabilities.workspaceWrite || auth.capabilities.shell;
    if (effectivePermission === "none" && (isWriter || auth.capabilities.workspaceRead)) {
      throw new Error("Cannot detach a helper after workspace access was revoked.");
    }
    if (isWriter) {
      if (readOnlyGeneration) {
        throw new Error("Cannot detach a writing helper under read-only or no-access permission.");
      }
      if (effectivePermission === "ask" && !target.hasUpfrontBackgroundGrants) {
        throw new Error(
          "Cannot detach a writing helper under Ask permission without active background grants.",
        );
      }
      if (isWorktreeEnabled() && input.worktreeManager && liveWorkspace.folderPath) {
        const isGit = await input.worktreeManager.isGitRepository(liveWorkspace.folderPath);
        if (isGit && !target.hasAllocatedWorktree) {
          throw new Error(
            "Cannot detach a shared-checkout writing helper in a Git repository; start it in an isolated worktree instead.",
          );
        }
      }
    }

    let transitionedLane = false;
    if (input.detachRuntimeChild) {
      const moved = input.detachRuntimeChild(scope, runId);
      if (!moved) {
        throw new Error("Could not transition the foreground helper into the background lane.");
      }
      transitionedLane = true;
    }

    const detachedRunId = safeId("run");
    const detachedChildId = safeId("child");
    const remainingMs = auth.expiresAt - issuedAt;
    const detachedAuthority = createSubagentAuthorityV2({
      grantId: safeId("grant"),
      treeRootId: detachedRunId,
      runId: detachedRunId,
      authorityRevision: auth.authorityRevision,
      generationId: auth.generationId,
      chatId: auth.chatId,
      workspaceId: auth.workspaceId,
      workspaceRevision: auth.workspaceRevision,
      ownerDocumentId: input.getOwnerDocumentId?.() ?? auth.ownerDocumentId,
      providerFingerprint: auth.providerFingerprint,
      modelFingerprint: auth.modelFingerprint,
      execution: "background",
      thinkingLevel: auth.thinkingLevel,
      context: "fresh",
      contextRevision: auth.contextRevision,
      depth: 1,
      capabilities: auth.capabilities,
      budgets: {
        ...auth.budgets,
        deadlineMs: remainingMs,
      },
      expiresAt: auth.expiresAt,
    });
    const safeLabel = sanitizeSubagentSnapshotText(target.task.label).trim() || target.task.role;
    const taskPreview = safeTaskPreview(target.task.task);
    const sourceSnapshot: SubagentRunSnapshotV2 = {
      version: 2,
      runId,
      groupId: target.groupId,
      generationId: auth.generationId,
      chatId: auth.chatId,
      workspaceId: auth.workspaceId,
      childId: runId,
      depth: 1,
      execution: "foreground",
      context: "fresh",
      authorityRevision: auth.authorityRevision,
      role: target.task.role,
      ...(target.customAgent ? { agentName: target.customAgent.name } : {}),
      label: safeLabel,
      taskPreview,
      state: "running",
      activity: "Detached to run in the background.",
      revision: 1,
      startedAt: issuedAt,
      updatedAt: issuedAt,
      modelId: target.runtime.model.id,
      providerId: target.runtime.provider.id,
      ...(isGenerationThinkingLevel(target.thinkingLevel)
        ? { thinkingLevel: target.thinkingLevel }
        : {}),
      turns: 0,
      tools: 0,
      tokens: 0,
      warnings: [],
      ...(target.worktreeSummary ? { worktreeSummary: target.worktreeSummary } : {}),
    };
    const detachedSnapshot: SubagentRunSnapshotV2 = {
      version: 2,
      runId: detachedRunId,
      groupId: target.groupId,
      generationId: auth.generationId,
      chatId: auth.chatId,
      workspaceId: auth.workspaceId,
      childId: detachedChildId,
      depth: 1,
      execution: "background",
      context: "fresh",
      authorityRevision: detachedAuthority.authorityRevision,
      role: target.task.role,
      ...(target.customAgent ? { agentName: target.customAgent.name } : {}),
      label: safeLabel,
      taskPreview,
      state: "queued",
      activity: "Detached to run in the background.",
      revision: 1,
      startedAt: issuedAt,
      updatedAt: issuedAt,
      modelId: target.runtime.model.id,
      providerId: target.runtime.provider.id,
      ...(isGenerationThinkingLevel(target.thinkingLevel)
        ? { thinkingLevel: target.thinkingLevel }
        : {}),
      turns: 0,
      tools: 0,
      tokens: 0,
      warnings: [],
      ...(target.worktreeSummary ? { worktreeSummary: target.worktreeSummary } : {}),
    };

    const detachedWorktreeRecord =
      target.hasAllocatedWorktree && input.worktreeManager
        ? await input.worktreeManager.getRecord(runId)
        : undefined;
    const validDetachedWorktree =
      detachedWorktreeRecord &&
      detachedWorktreeRecord.managedWorktree.worktreePath === target.workspaceRoot
        ? detachedWorktreeRecord
        : undefined;
    // Never spoof folderPath when no matching managed worktree record exists:
    // keep liveWorkspace / currentParent unchanged so runHostVerifyCommand fails
    // closed if workspace.folderPath !== target.workspaceRoot.
    const detachedEffectiveWorkspace: Workspace = validDetachedWorktree
      ? {
          ...liveWorkspace,
          folderPath: validDetachedWorktree.managedWorktree.worktreePath,
          managedWorktree: { ...validDetachedWorktree.managedWorktree },
        }
      : liveWorkspace;
    const detachedLedger = new SubagentApprovalLedgerV2(now);
    let detachedNeedsAttentionHooks: BackgroundSubagentNeedsAttentionHooksV2 | undefined;
    const detachedRequestApproval = input.requestApproval
      ? wrapBackgroundNeedsAttentionApproval({
          requestApproval: input.requestApproval,
          onNeedsAttention: async (activity) => {
            await detachedNeedsAttentionHooks?.markNeedsAttention(activity);
          },
          onResumed: async () => {
            await detachedNeedsAttentionHooks?.resumeFromNeedsAttention();
          },
          withoutInferenceLease: async <T>(operation: () => Promise<T>): Promise<T> =>
            detachedNeedsAttentionHooks
              ? detachedNeedsAttentionHooks.withoutInferenceLease(operation)
              : operation(),
          pauseDeadline: () => {
            detachedNeedsAttentionHooks?.pauseDeadline();
          },
          resumeDeadline: () => {
            detachedNeedsAttentionHooks?.resumeDeadline();
          },
          timeoutMs: SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS,
        })
      : undefined;
    const detachedLiveWorkspaceForRun = async (
      workspaceId: string,
    ): Promise<Workspace | undefined> => {
      if (!input.currentWorkspace) return detachedEffectiveWorkspace;
      const currentParent = await input.currentWorkspace(workspaceId);
      if (!currentParent) return undefined;
      if (validDetachedWorktree) {
        return {
          ...currentParent,
          folderPath: validDetachedWorktree.managedWorktree.worktreePath,
          managedWorktree: { ...validDetachedWorktree.managedWorktree },
        };
      }
      return currentParent;
    };
    const detachedValidateWorkspaceForRun = async (candidate: Workspace): Promise<void> => {
      if (validDetachedWorktree && input.worktreeManager) {
        await input.worktreeManager.validateAllocatedWorktree(candidate);
        if (input.validateWorkspace && input.currentWorkspace) {
          const currentParent = await input.currentWorkspace(candidate.id);
          if (!currentParent) {
            throw new Error("Subagent parent workspace is no longer available.");
          }
          await input.validateWorkspace(currentParent);
        }
        return;
      }
      if (input.validateWorkspace) {
        await input.validateWorkspace(candidate);
      }
    };

    try {
      await input.backgroundRuntime.launch({
        prepared: {
          authority: detachedAuthority,
          snapshot: detachedSnapshot,
          task: target.task.task,
          groupId: target.groupId,
          resumedFromRunId: runId,
          ...(target.hasAllocatedWorktree ? { worktreeOwnerRunId: runId } : {}),
          ...(target.task.outputSchema !== undefined
            ? { outputSchemaDigest: subagentOutputSchemaDigest(target.task.outputSchema) }
            : {}),
          ...(target.customAgent
            ? {
                customAgentName: target.customAgent.name,
                customAgentDigest: target.customAgent.digest,
              }
            : {}),
        },
        execution: {
          runtime: target.runtime,
          thinkingLevel: target.thinkingLevel,
          workspaceRoot: target.workspaceRoot,
          permission: effectivePermission,
          inheritedCeiling: input.inheritedCeiling,
          request: target.task,
          ...(target.customAgent
            ? {
                customAgent: {
                  name: target.customAgent.name,
                  promptBody: target.customAgent.promptBody,
                  digest: target.customAgent.digest,
                },
              }
            : {}),
          ...(target.agentRefinement ? { agentRefinement: target.agentRefinement } : {}),
          ...(target.agentMemoryPrompt ? { agentMemoryPrompt: target.agentMemoryPrompt } : {}),
          hasAllocatedWorktree: target.hasAllocatedWorktree,
          ...(input.lspPrepassEnabled !== undefined
            ? { lspPrepassEnabled: input.lspPrepassEnabled }
            : {}),
          ...(target.watchdogController
            ? { createWatchdogController: () => target.watchdogController! }
            : input.createWatchdogController
              ? { createWatchdogController: input.createWatchdogController }
              : {}),
          bindNeedsAttentionHooks: (hooks) => {
            detachedNeedsAttentionHooks = hooks;
          },
          ...(input.shellBinary && input.store?.selection === "v2"
            ? {
                acceptanceHostShell: {
                  workspace: detachedEffectiveWorkspace,
                  parentPermission: effectivePermission,
                  ledger: detachedLedger,
                  journal: input.store,
                  currentAuthority: () => detachedAuthority,
                  currentWorkspace: detachedLiveWorkspaceForRun,
                  validateWorkspace: detachedValidateWorkspaceForRun,
                  requestApproval: detachedRequestApproval ?? (async () => false),
                  binary: input.shellBinary,
                  registry: input.workspaceOperationRegistry,
                  now,
                  randomUUID: allocateUuid,
                },
              }
            : {}),
          detachedRunner: {
            waitForResult: target.waitForResult,
            steer: target.steer,
            cancel: target.cancel,
            worktreeOwnerRunId: runId,
          },
        },
      });
    } catch (error) {
      if (transitionedLane) {
        input.reattachRuntimeChild?.(scope, runId);
      }
      throw error;
    }

    target.markDetached(detachedRunId);
    return {
      sourceSnapshot,
      snapshot: detachedSnapshot,
      groupId: target.groupId,
    };
  }

  return {
    detachRun: detachForegroundToBackground,
    async launchBackgroundBatch(params: {
      readonly groupId: string;
      readonly request: SubagentToolRequest;
      readonly identities: readonly SubagentRunIdentity[];
      readonly signal?: AbortSignal;
    }): Promise<string> {
      if (params.request.context === "fork") {
        throw new Error(
          'Background subagents require fresh context; pass context: "fresh" or execution: "foreground".',
        );
      }
      const { launched } = await launchResolvedTasks({
        groupId: params.groupId,
        tasks: params.request.tasks,
        requestCapabilities: params.request.capabilities,
        identities: params.identities,
        signal: params.signal,
      });

      const lines = [
        `Started ${launched.length} background ${launched.length === 1 ? "helper" : "helpers"} in group \`${params.groupId}\`:`,
      ];
      for (const item of launched) {
        const wtText = item.worktreeSummary
          ? ` (isolated worktree branch \`${item.worktreeSummary.branch}\`)`
          : "";
        lines.push(`- **${item.label}** (runId: \`${item.runId}\`, role: ${item.role})${wtText}`);
        if (item.warning) lines.push(`  Warning: ${item.warning}`);
      }
      lines.push(
        "Reports will arrive automatically as notices in this chat when they finish — do not poll in a loop.",
      );
      return lines.join("\n");
    },

    async manage(action: SubagentManagementToolAction, signal?: AbortSignal): Promise<string> {
      if (!isBackgroundEnabled()) {
        throw new Error("Background subagent management is disabled.");
      }
      if (signal?.aborted) {
        throw signal.reason instanceof Error
          ? signal.reason
          : new Error("Parent generation cancelled.");
      }

      switch (action.action) {
        case "status": {
          const all = await scopedChatRuns();
          const filtered = all.filter((run) => {
            if (action.runId) return run.snapshot.runId === action.runId;
            if (action.groupId) {
              return (run.groupId ?? run.snapshot.groupId) === action.groupId;
            }
            return true;
          });
          if (filtered.length === 0) {
            return action.runId
              ? `No background helper found with runId \`${action.runId}\` in this chat.`
              : action.groupId
                ? `No background helpers found in group \`${action.groupId}\` in this chat.`
                : "No background helpers are recorded for this chat.";
          }
          return filtered.map(formatRunStatusBlock).join("\n\n");
        }

        case "wait": {
          const timeoutMs = Math.min(Math.max(1, action.timeoutMs), MAX_SUBAGENT_WAIT_TIMEOUT_MS);
          const selectTargets = async (): Promise<BackgroundSubagentRunV2[]> => {
            const all = await scopedChatRuns();
            return all.filter((run) =>
              action.runId
                ? run.snapshot.runId === action.runId
                : (run.groupId ?? run.snapshot.groupId) === action.groupId,
            );
          };
          const allSettledOrAttention = (runs: readonly BackgroundSubagentRunV2[]): boolean =>
            runs.length > 0 &&
            runs.every(
              (run) =>
                isSubagentRunStateTerminal(run.snapshot.state) ||
                run.snapshot.state === "needs_attention",
            );

          let targets = await selectTargets();
          if (targets.length === 0) {
            throw new Error("No matching background subagent run was found in this chat.");
          }
          if (!allSettledOrAttention(targets)) {
            await new Promise<void>((resolve) => {
              let settled = false;
              const timerRef: { current?: ReturnType<typeof setTimeout> } = {};
              const finish = () => {
                if (settled) return;
                settled = true;
                if (timerRef.current) clearTimeout(timerRef.current);
                offTerminal();
                offAttention();
                signal?.removeEventListener("abort", finish);
                resolve();
              };
              const check = () => {
                void selectTargets().then(
                  (next) => {
                    targets = next;
                    if (allSettledOrAttention(next)) finish();
                  },
                  () => undefined,
                );
              };
              const offTerminal = input.backgroundRuntime.onTerminal(() => check());
              const offAttention = input.backgroundRuntime.onNeedsAttention(() => check());
              signal?.addEventListener("abort", finish, { once: true });
              timerRef.current = setTimeout(finish, timeoutMs);
              // Re-check immediately after subscribing to close subscribe-vs-complete races.
              check();
            });
            targets = await selectTargets();
          }

          for (const run of targets) {
            if (isSubagentRunStateTerminal(run.snapshot.state)) {
              await input.notices?.markConsumedByWait(scope, run.snapshot.runId);
            }
          }
          const stillActive = targets.filter(
            (run) => !isSubagentRunStateTerminal(run.snapshot.state),
          );
          const header =
            stillActive.length === 0
              ? `All ${targets.length} awaited ${targets.length === 1 ? "helper" : "helpers"} settled:`
              : `Wait returned after ${timeoutMs} ms (${stillActive.length} still active or waiting for attention):`;
          return [header, ...targets.map(formatRunStatusBlock)].join("\n\n");
        }

        case "stop": {
          const stopFn =
            input.stopRun ?? ((s, runId) => input.backgroundRuntime.stopForChat(s, runId));
          const result = await stopFn(scope, action.runId);
          if (
            !result ||
            result.snapshot.chatId !== scope.chatId ||
            result.snapshot.workspaceId !== scope.workspaceId
          ) {
            throw new Error(`No matching subagent run \`${action.runId}\` was found in this chat.`);
          }
          await input.notices?.markStoppedByCaller(scope, action.runId);
          return result.changed
            ? `Stopped helper \`${action.runId}\` (state: ${result.snapshot.state}).`
            : `Helper \`${action.runId}\` is already in state ${result.snapshot.state}.`;
        }

        case "steer": {
          const steerFn =
            input.steerRun ??
            (async (s, runId, instruction) => {
              const res = await input.backgroundRuntime.manageForChat(s, {
                version: 2,
                action: "steer",
                runId,
                instruction,
              });
              if (res.action !== "steer") {
                throw new Error("Unexpected subagent steer response.");
              }
              return { snapshot: res.snapshot };
            });
          const result = await steerFn(scope, action.runId, action.instruction);
          return `Delivered steering guidance to helper \`${action.runId}\` (state: ${result.snapshot.state}).`;
        }

        case "retry": {
          const prior = await input.backgroundRuntime.getRun(action.runId);
          if (
            !prior ||
            prior.snapshot.chatId !== input.chatId ||
            prior.snapshot.workspaceId !== input.workspace.id
          ) {
            throw new Error(
              `No matching background subagent run \`${action.runId}\` was found in this chat.`,
            );
          }
          if (!isSubagentRunStateTerminal(prior.snapshot.state)) {
            throw new Error("Only terminal background subagent runs can be retried.");
          }
          let priorOutputSchema: Readonly<Record<string, unknown>> | undefined;
          if (prior.manifest.outputSchemaDigest !== undefined) {
            if (!subagentStructuredOutputEnabled()) {
              throw new Error(
                "Cannot retry a structured-output helper while structured output is disabled.",
              );
            }
            const resolvedSchema = input.backgroundRuntime.getOutputSchemaForRun?.(
              prior.snapshot.runId,
              scope,
            );
            if (
              !resolvedSchema ||
              subagentOutputSchemaDigest(resolvedSchema) !== prior.manifest.outputSchemaDigest
            ) {
              throw new Error(
                "Cannot retry this helper because its original outputSchema is no longer available in memory (for example, after restart). Launch a new subagent with the schema instead.",
              );
            }
            priorOutputSchema = resolvedSchema;
          }
          let priorAcceptance: SubagentAcceptanceSpec | undefined;
          if (prior.manifest.acceptancePolicyDigest !== undefined) {
            if (!subagentAcceptanceGatesEnabled()) {
              throw new Error(
                "Cannot retry an acceptance-gated helper while acceptance gates are disabled.",
              );
            }
            const resolvedAcceptance = input.backgroundRuntime.getAcceptanceSpecForRun?.(
              prior.snapshot.runId,
              scope,
            );
            if (
              !resolvedAcceptance ||
              resolvedAcceptance.policyDigest !== prior.manifest.acceptancePolicyDigest
            ) {
              throw new Error(
                "Cannot retry this helper because its original acceptance gate specification is no longer available in memory (for example, after restart). Launch a new subagent with the gate instead.",
              );
            }
            priorAcceptance = resolvedAcceptance.spec;
          }
          let retryCustomAgentName: string | undefined;
          let retryExpectedCustomAgentDigest: string | undefined;
          if (
            prior.manifest.customAgentName !== undefined ||
            prior.snapshot.agentName !== undefined
          ) {
            if (
              prior.manifest.customAgentName === undefined ||
              prior.manifest.customAgentDigest === undefined ||
              (prior.snapshot.agentName !== undefined &&
                prior.snapshot.agentName !== prior.manifest.customAgentName)
            ) {
              throw new Error(
                "Cannot retry this custom-agent helper because its original custom agent identity or digest is incomplete. Launch a fresh run with the approved custom agent instead.",
              );
            }
            if (!subagentCustomAgentsEnabled() || !input.resolveCustomAgent) {
              throw new Error(
                "Cannot retry a custom-agent helper while custom agents are disabled or unavailable.",
              );
            }
            retryCustomAgentName = prior.manifest.customAgentName;
            retryExpectedCustomAgentDigest = prior.manifest.customAgentDigest;
          }
          const newRunId = safeId("run");
          const newChildId = safeId("child");
          const newGroupId = safeId("group");
          const priorCaps = prior.manifest.authority.capabilities;
          const retryTask: SubagentTaskRequest = {
            role: prior.snapshot.role,
            label: prior.snapshot.label,
            task: prior.manifest.task,
            ...(retryCustomAgentName !== undefined ? { agent: retryCustomAgentName } : {}),
            ...(priorOutputSchema ? { outputSchema: priorOutputSchema } : {}),
            ...(priorAcceptance ? { acceptance: priorAcceptance } : {}),
            capabilities: {
              workspaceRead: priorCaps.workspaceRead,
              workspaceWrite: priorCaps.workspaceWrite,
              shell: priorCaps.shell,
              delegate: false,
              web: priorCaps.web,
              mcp: priorCaps.mcp
                .map((s) => ({
                  serverId: s.serverId,
                  tools: s.tools.filter((t) => t.effect === "read").map((t) => t.toolName),
                }))
                .filter((s) => s.tools.length > 0),
              mcpMutations: priorCaps.mcp
                .map((s) => ({
                  serverId: s.serverId,
                  tools: s.tools.filter((t) => t.effect === "mutating").map((t) => t.toolName),
                }))
                .filter((s) => s.tools.length > 0),
            },
          };
          await launchResolvedTasks({
            groupId: newGroupId,
            tasks: [retryTask],
            requestCapabilities: retryTask.capabilities,
            identities: [{ runId: newRunId, groupId: newGroupId, childId: newChildId }],
            retryOfRunId: action.runId,
            ...(retryExpectedCustomAgentDigest !== undefined
              ? { expectedCustomAgentDigest: retryExpectedCustomAgentDigest }
              : {}),
            signal,
          });
          return `Retried helper \`${action.runId}\` as fresh background run \`${newRunId}\` in group \`${newGroupId}\` (fresh authority resolved).`;
        }

        case "resume": {
          const prior = await input.backgroundRuntime.getRun(action.runId);
          if (
            !prior ||
            prior.snapshot.chatId !== input.chatId ||
            prior.snapshot.workspaceId !== input.workspace.id
          ) {
            throw new Error(
              `No matching background subagent run \`${action.runId}\` was found in this chat.`,
            );
          }
          if (!isSubagentRunStateTerminal(prior.snapshot.state)) {
            throw new Error("Only terminal background subagent runs can be resumed.");
          }
          let priorOutputSchema: Readonly<Record<string, unknown>> | undefined;
          if (prior.manifest.outputSchemaDigest !== undefined) {
            if (!subagentStructuredOutputEnabled()) {
              throw new Error(
                "Cannot resume a structured-output helper while structured output is disabled.",
              );
            }
            const resolvedSchema = input.backgroundRuntime.getOutputSchemaForRun?.(
              prior.snapshot.runId,
              scope,
            );
            if (
              !resolvedSchema ||
              subagentOutputSchemaDigest(resolvedSchema) !== prior.manifest.outputSchemaDigest
            ) {
              throw new Error(
                "Cannot resume this helper because its original outputSchema is no longer available in memory (for example, after restart). Launch a new subagent with the schema instead.",
              );
            }
            priorOutputSchema = resolvedSchema;
          }
          let priorAcceptance: SubagentAcceptanceSpec | undefined;
          if (prior.manifest.acceptancePolicyDigest !== undefined) {
            if (!subagentAcceptanceGatesEnabled()) {
              throw new Error(
                "Cannot resume an acceptance-gated helper while acceptance gates are disabled.",
              );
            }
            const resolvedAcceptance = input.backgroundRuntime.getAcceptanceSpecForRun?.(
              prior.snapshot.runId,
              scope,
            );
            if (
              !resolvedAcceptance ||
              resolvedAcceptance.policyDigest !== prior.manifest.acceptancePolicyDigest
            ) {
              throw new Error(
                "Cannot resume this helper because its original acceptance gate specification is no longer available in memory (for example, after restart). Launch a new subagent with the gate instead.",
              );
            }
            priorAcceptance = resolvedAcceptance.spec;
          }
          let resumeCustomAgentName: string | undefined;
          let resumeExpectedCustomAgentDigest: string | undefined;
          if (
            prior.manifest.customAgentName !== undefined ||
            prior.snapshot.agentName !== undefined
          ) {
            if (
              prior.manifest.customAgentName === undefined ||
              prior.manifest.customAgentDigest === undefined ||
              (prior.snapshot.agentName !== undefined &&
                prior.snapshot.agentName !== prior.manifest.customAgentName)
            ) {
              throw new Error(
                "Cannot resume this custom-agent helper because its original custom agent identity or digest is incomplete. Launch a fresh run with the approved custom agent instead.",
              );
            }
            if (!subagentCustomAgentsEnabled() || !input.resolveCustomAgent) {
              throw new Error(
                "Cannot resume a custom-agent helper while custom agents are disabled or unavailable.",
              );
            }
            resumeCustomAgentName = prior.manifest.customAgentName;
            resumeExpectedCustomAgentDigest = prior.manifest.customAgentDigest;
          }
          let rawSeed =
            (await input.readPriorTranscript?.(action.runId).catch(() => undefined)) ??
            prior.terminalReport ??
            prior.snapshot.terminalMarkdown ??
            "";
          rawSeed = sanitizeSubagentSnapshotText(rawSeed).trim();
          const clippedSeed = clipText(rawSeed, MAX_PRIOR_TRANSCRIPT_SEED_CHARS);
          const sanitizedInstruction = sanitizeSubagentSnapshotText(action.instruction).trim();
          const seedSection = clippedSeed.text
            ? `${fenceAsData(
                `Previous run transcript${clippedSeed.truncated ? " (truncated)" : ""}`,
                clippedSeed.text,
              )}\n\n`
            : "";
          const combinedTask = clipText(
            `${seedSection}Continue from the previous helper run with this instruction:\n${sanitizedInstruction}`,
            MAX_SUBAGENT_TASK_CHARS,
          ).text;

          const newRunId = safeId("run");
          if (newRunId === action.runId) {
            throw new Error("Resumed run must allocate a distinct runId.");
          }
          const newChildId = safeId("child");
          const newGroupId = safeId("group");
          const priorCaps = prior.manifest.authority.capabilities;
          const resumeTask: SubagentTaskRequest = {
            role: prior.snapshot.role,
            label: prior.snapshot.label,
            task: combinedTask,
            ...(resumeCustomAgentName !== undefined ? { agent: resumeCustomAgentName } : {}),
            ...(priorOutputSchema ? { outputSchema: priorOutputSchema } : {}),
            ...(priorAcceptance ? { acceptance: priorAcceptance } : {}),
            capabilities: {
              workspaceRead: priorCaps.workspaceRead,
              workspaceWrite: priorCaps.workspaceWrite,
              shell: priorCaps.shell,
              delegate: false,
              web: priorCaps.web,
              mcp: priorCaps.mcp
                .map((s) => ({
                  serverId: s.serverId,
                  tools: s.tools.filter((t) => t.effect === "read").map((t) => t.toolName),
                }))
                .filter((s) => s.tools.length > 0),
              mcpMutations: priorCaps.mcp
                .map((s) => ({
                  serverId: s.serverId,
                  tools: s.tools.filter((t) => t.effect === "mutating").map((t) => t.toolName),
                }))
                .filter((s) => s.tools.length > 0),
            },
          };
          await launchResolvedTasks({
            groupId: newGroupId,
            tasks: [resumeTask],
            requestCapabilities: resumeTask.capabilities,
            identities: [{ runId: newRunId, groupId: newGroupId, childId: newChildId }],
            resumedFromRunId: action.runId,
            ...(resumeExpectedCustomAgentDigest !== undefined
              ? { expectedCustomAgentDigest: resumeExpectedCustomAgentDigest }
              : {}),
            signal,
          });
          return `Resumed helper \`${action.runId}\` as fresh background run \`${newRunId}\` in group \`${newGroupId}\` (fresh authority resolved).`;
        }

        case "detach": {
          const detached = await detachForegroundToBackground(action.runId);
          return `Detached foreground helper \`${action.runId}\` into background run \`${detached.snapshot.runId}\` in group \`${detached.groupId}\`. Its report will arrive as a notice when it finishes.`;
        }
      }
    },
  };
}

export type SubagentBackgroundBridge = ReturnType<typeof createSubagentBackgroundBridge>;
