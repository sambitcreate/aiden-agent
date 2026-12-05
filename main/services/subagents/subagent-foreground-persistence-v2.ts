import { createHash, randomUUID } from "node:crypto";
import type { ThinkingLevel } from "@earendil-works/pi-agent-core";
import {
  adaptSubagentRunSnapshotV2ToV1,
  isSafeSubagentIdentifier,
  MAX_SUBAGENT_MILESTONES,
  parseSubagentRunSnapshotV2,
  parseSubagentRunUsageSummaryV2,
  parseSubagentWorkflowMetaV1,
  SUBAGENT_V2_ACTIVE_STATES,
  subagentRunSnapshotProgresses,
  type SubagentAcceptanceStatus,
  type SubagentMilestoneKind,
  type SubagentRunSnapshotV1,
  type SubagentRunSnapshotV2,
  type SubagentRunSnapshot,
  type SubagentRunUsageSummaryV2,
  type SubagentWatchdogStatus,
  type SubagentWorkflowMetaV1,
} from "../../../renderer/shared/subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotText,
} from "../../../renderer/shared/subagent-safe-text.js";
import { boundedUnicodePrefix } from "../../../renderer/shared/unicode-prefix.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import { scheduledProviderFingerprint } from "../schedule-provider-binding.js";
import type { Workspace, WorkspacePermission } from "../types.js";
import {
  createSubagentAuthorityV2,
  resolveSubagentCapabilitiesV2,
  subagentCapabilitiesAreSubsetV2,
  type SubagentAuthorityV2,
  type SubagentCapabilitySetV2,
  type SubagentMcpScopeV2,
} from "./authority-v2.js";
import {
  MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
  MAX_SUBAGENT_CHILD_TOOL_CALLS,
  MAX_SUBAGENT_CHILD_TURNS,
} from "./subagent-child-policy.js";
import {
  MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
  MAX_SUBAGENT_SUMMARY_CHARS,
  type SubagentTaskRequest,
  type SubagentTaskResult,
  type SubagentRequestedCapabilities,
} from "./contracts.js";
import type { SubagentRunIdentity } from "./subagent-event-projector.js";
import type { ProductionSubagentRunStore } from "./subagent-run-store-production.js";
import type { NativeSubagentPrivateRunManifestV2 } from "./subagent-run-store-v2-core.js";
import { SubagentApprovalLedgerV2, SubagentRunGrantV2 } from "./approval-v2.js";
import {
  resolveSubagentAcceptancePolicy,
  type SubagentAcceptanceRecordV2,
} from "./subagent-acceptance-core.js";
import { subagentAcceptanceGatesEnabled } from "./feature-flag.js";
import { MAX_QUEUED_SUBAGENT_CHILDREN } from "./concurrency-gate.js";
import type { SubagentControlMainV2 } from "./subagent-control-main.js";
import type { ToolApprovalPrompt } from "../tool-approval.js";
import type { WorkspaceOperationRegistry } from "../workspace-operation-registry.js";
import {
  createSubagentOutboundApprovalBrokerV2,
  type SubagentOutboundToolBindingV2,
} from "./outbound-approval-v2.js";
import { resolveRequestedSubagentCapabilitiesV2 } from "./request-capabilities-v2.js";
import { SubagentNetworkBudgetV2 } from "./network-budget-v2.js";
import {
  createSubagentWorkspaceWriteApprovalBrokerV2,
  subagentWorkspaceRevisionV2,
  type SubagentWorkspaceWriteToolBindingV2,
} from "./subagent-workspace-write.js";
import {
  createSubagentMcpMutationBrokerV2,
  type SubagentMcpMutationBindingV2,
  type SubagentMcpMutationHostV2,
} from "./subagent-mcp-mutation.js";
import {
  createSubagentShellBrokerV2,
  SUBAGENT_RUN_COMMAND_TOOL_NAME,
  SUBAGENT_SHELL_TIMEOUT_MS,
  type SubagentShellToolBindingV2,
} from "./subagent-shell.js";
import {
  runSubagentShellProductionInert,
  type SubagentShellResult,
} from "./subagent-shell-runner-io.js";
import {
  decideSubagentWorktreeIsolation,
  type SubagentWorktreeAllocationResult,
  type SubagentWorktreeManager,
} from "./subagent-worktree-manager.js";
import {
  subagentOutputSchemaDigest,
  type SubagentStructuredOutputStatus,
} from "./subagent-structured-output.js";
import type { SubagentWorktreeSummary } from "../../../renderer/shared/subagent-runs.js";
import { MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS } from "../../../renderer/shared/subagent-escalations.js";

const READ_ONLY_CAPABILITIES: SubagentCapabilitySetV2 = {
  workspaceRead: true,
  workspaceWrite: false,
  shell: false,
  web: false,
  delegation: false,
  mcp: [],
};

export const SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER = 4;
export const MAX_SUBAGENT_CUMULATIVE_TOKENS = 10_000_000;

/**
 * Pi already enforces the model context window on every provider request. The
 * tree ledger counts reported input again on every turn, so its cumulative
 * allowance must span multiple requests instead of reusing the one-request
 * context ceiling. Keep the cost/lifecycle bound finite and host-owned.
 */
export function cumulativeSubagentTokenBudget(contextWindow: number | undefined): number {
  const perRequestContext = Number.isSafeInteger(contextWindow) && (contextWindow ?? 0) > 0
    ? contextWindow!
    : 1_000_000;
  return Math.min(
    MAX_SUBAGENT_CUMULATIVE_TOKENS,
    perRequestContext * SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER,
  );
}

export interface ForegroundSubagentPersistenceV2Input {
  store: ProductionSubagentRunStore;
  generationId: string;
  chatId: string;
  workspace: Workspace;
  runtime: ResolvedModelRuntime;
  thinkingLevel: ThinkingLevel;
  ownerDocumentId: string;
  /** Optional dynamic owner resolver for desktop stream handoff across windows. */
  getOwnerDocumentId?: () => string;
  permission: WorkspacePermission;
  /** Active turn ceiling; stored workspace permission alone cannot authorize a child. */
  generationPermission?: WorkspacePermission | "read-only";
  control?: SubagentControlMainV2;
  applyControlSnapshot?: (
    snapshot: SubagentRunSnapshotV2,
  ) => SubagentRunSnapshotV1;
  currentControlSnapshot?: (runId: string) => SubagentRunSnapshotV1;
  settleControlSnapshots?: () => Promise<void>;
  onControlSnapshot?: (snapshot: SubagentRunSnapshotV1) => void;
  webEnabled?: boolean;
  writeEnabled?: boolean;
  fileMutatorBinary?: string;
  mcpInventory?: readonly SubagentMcpScopeV2[];
  mcpMutationsEnabled?: boolean;
  mcpMutationHost?: SubagentMcpMutationHostV2;
  shellEnabled?: boolean;
  shellBinary?: string;
  delegationEnabled?: boolean;
  worktreeManager?: SubagentWorktreeManager;
  worktreeEnabled?: boolean;
  /** True when depth-1 foreground children may block on `contact_supervisor` (extends `expiresAt` by cumulative pause headroom while keeping `budgets.deadlineMs` unchanged). */
  escalationsEligible?: boolean;
  /** False for Bot/unsupported turns so `prepareRun` matches `SubagentSupervisor.allowAcceptanceGates`. */
  acceptanceGatesEnabled?: boolean;
  /** True when `SubagentSupervisor` has `runAcceptanceReviewer` wired (even if `shellEnabled` is false). */
  acceptanceReviewerAvailable?: boolean;
  requestApproval?: (
    descriptor: Omit<ToolApprovalPrompt, "approvalId">,
    signal: AbortSignal | undefined,
    ownerDocumentId: string,
  ) => Promise<boolean>;
  currentWorkspace?: (workspaceId: string) => Promise<Workspace | undefined>;
  validateWorkspace?: (workspace: Workspace) => Promise<void>;
  workspaceOperationRegistry?: WorkspaceOperationRegistry;
  /** Optional live usage accessor (e.g. `projector.usageForRun`) for foreground V2 snapshots. */
  getRunUsage?: (runId: string) => SubagentRunUsageSummaryV2 | undefined;
  now?: () => number;
  randomUUID?: () => string;
}

/** The host-resolved runtime and effort one child runs with. */
export interface SubagentChildModelBinding {
  runtime: ResolvedModelRuntime;
  thinkingLevel: ThinkingLevel;
}

function fingerprint(value: unknown): string {
  return createHash("sha256").update(JSON.stringify(value)).digest("hex");
}

function modelFingerprint(runtime: ResolvedModelRuntime): string {
  return fingerprint({
    provider: scheduledProviderFingerprint(runtime.provider),
    id: runtime.model.id,
    api: runtime.model.api,
    providerId: runtime.model.provider,
    baseUrl: runtime.model.baseUrl ?? null,
    contextWindow: runtime.model.contextWindow ?? null,
    maxTokens: runtime.model.maxTokens ?? null,
  });
}

/**
 * Bridges the existing bounded renderer projector into canonical native V2
 * persistence. The private immutable authority is created once per run and is
 * never included in the returned renderer projection.
 */
export function createForegroundSubagentPersistenceV2(
  input: ForegroundSubagentPersistenceV2Input,
) {
  const now = input.now ?? Date.now;
  const allocateUuid = input.randomUUID ?? randomUUID;
  const safeGrantId = () => {
    for (let attempt = 0; attempt < 128; attempt++) {
      const candidate = `grant-${allocateUuid()}`;
      if (isSafeSubagentIdentifier(candidate)) return candidate;
    }
    throw new Error("Could not allocate a safe subagent grant identity.");
  };
  const safeTreeId = () => {
    for (let attempt = 0; attempt < 128; attempt++) {
      const candidate = `tree-${fingerprint(attempt === 0 ? input.generationId : [input.generationId, attempt]).slice(0, 32)}`;
      if (isSafeSubagentIdentifier(candidate)) return candidate;
    }
    throw new Error("Could not allocate a safe subagent tree identity.");
  };
  const authorities = new Map<string, SubagentAuthorityV2>();
  const allocatedWorktrees = new Map<string, SubagentWorktreeAllocationResult>();
  const worktreeSummaries = new Map<string, SubagentWorktreeSummary>();
  const outputSchemaDigests = new Map<string, string>();
  const structuredOutputStatuses = new Map<string, SubagentStructuredOutputStatus>();
  const acceptancePolicyDigests = new Map<string, string>();
  const acceptanceStatuses = new Map<string, SubagentAcceptanceStatus>();
  const watchdogStatuses = new Map<string, SubagentWatchdogStatus>();
  const customAgentMetaByRunId = new Map<string, { readonly name: string; readonly digest: string }>();
  const usageByRunId = new Map<string, SubagentRunUsageSummaryV2>();
  const workflowMetaByRunId = new Map<string, SubagentWorkflowMetaV1>();
  const workflowStartedRuns = new Set<string>();
  const workflowTerminalMilestoneByRunId = new Map<string, "stage_completed" | "lane_blocked">();
  const verifyingMilestoneRuns = new Set<string>();
  const implementerShellGrants = new Map<string, SubagentRunGrantV2>();
  const approvals = new SubagentApprovalLedgerV2(now);
  const revokedRuns = new Set<string>();
  const networkBudgets = new SubagentNetworkBudgetV2();
  const lastCanonicalSnapshots = new Map<string, SubagentRunSnapshotV2>();
  const preparedRuns = new Map<
    string,
    {
      stop(reason?: Error): void;
      steer?(instruction: string): Promise<void> | void;
      controlRegistered: boolean;
    }
  >();
  let controlPersistenceTail: Promise<void> = Promise.resolve();
  let controlPersistenceError: unknown;
  const providerBinding = scheduledProviderFingerprint(input.runtime.provider);
  const modelBinding = modelFingerprint(input.runtime);
  const workspaceBinding = subagentWorkspaceRevisionV2(input.workspace);
  function revokeAuthority(runId: string): void {
    revokedRuns.add(runId);
    const authority = authorities.get(runId);
    if (authority) networkBudgets.release(authority);
  }
  function prepareAuthority(
    identity: SubagentRunIdentity,
    contextMode: "fresh" | "fork",
    contextRevision: string,
    deadlineMs: number,
    maxTurns: number,
    requestedCapabilities: SubagentRequestedCapabilities,
    parentAuthority?: SubagentAuthorityV2,
    childModel?: SubagentChildModelBinding,
    overrideWorkspaceRevision?: string,
    forceReadOnlyRole = false,
  ): SubagentAuthorityV2 {
    const existing = authorities.get(identity.runId);
    if (existing) return existing;
    const issuedAt = now();
    if (!Number.isFinite(issuedAt) || issuedAt < 0) {
      throw new Error("Invalid subagent authority clock.");
    }
    if (parentAuthority) {
      const currentParent = authorities.get(parentAuthority.runId);
      if (
        !currentParent ||
        revokedRuns.has(parentAuthority.runId) ||
        JSON.stringify(currentParent) !== JSON.stringify(parentAuthority) ||
        parentAuthority.depth !== 1 ||
        parentAuthority.execution !== "foreground" ||
        parentAuthority.capabilities.delegation !== true ||
        parentAuthority.expiresAt <= issuedAt
      ) {
        throw new Error(
          "Nested subagent parent authority is stale, revoked, or ineligible.",
        );
      }
    }
    const availableMcpInventory = (input.mcpInventory ?? []).flatMap(
      (scope) => {
        const tools = scope.tools.filter(
          (tool) =>
            tool.effect === "read" || input.mcpMutationsEnabled === true,
        );
        return tools.length > 0 ? [{ ...scope, tools }] : [];
      },
    );
    const exactRequested = resolveRequestedSubagentCapabilitiesV2(
      requestedCapabilities,
      availableMcpInventory,
    );
    if (
      parentAuthority &&
      !subagentCapabilitiesAreSubsetV2(
        exactRequested,
        parentAuthority.capabilities,
      )
    ) {
      throw new Error(
        "A nested subagent request cannot widen its parent capability ceiling.",
      );
    }
    const generationPermission = input.generationPermission ?? input.permission;
    const generationWritable = generationPermission === "ask" || generationPermission === "full";
    const writeAvailable =
      input.writeEnabled === true &&
      generationWritable &&
      (input.permission === "ask" || input.permission === "full") &&
      typeof input.requestApproval === "function" &&
      typeof input.currentWorkspace === "function" &&
      typeof input.validateWorkspace === "function";
    const shellAvailable =
      input.shellEnabled === true &&
      generationWritable &&
      typeof input.shellBinary === "string" &&
      input.shellBinary.length > 0 &&
      input.permission !== "none" &&
      typeof input.requestApproval === "function" &&
      typeof input.currentWorkspace === "function" &&
      typeof input.validateWorkspace === "function";
    const availableCapabilities: SubagentCapabilitySetV2 = {
      ...READ_ONLY_CAPABILITIES,
      workspaceWrite: writeAvailable,
      shell: shellAvailable,
      web: input.webEnabled === true,
      delegation: input.delegationEnabled === true,
      mcp: availableMcpInventory,
    };
    const roleCapabilities: SubagentCapabilitySetV2 = forceReadOnlyRole
      ? {
          ...availableCapabilities,
          workspaceWrite: false,
          shell: false,
        }
      : availableCapabilities;
    const capabilities = resolveSubagentCapabilitiesV2({
      requested: exactRequested,
      root: parentAuthority?.capabilities ?? availableCapabilities,
      parent: parentAuthority?.capabilities ?? availableCapabilities,
      role: roleCapabilities,
      rollout: {
        background: false,
        fork: contextMode === "fork",
        workspaceWrite: writeAvailable,
        shell: shellAvailable,
        web: input.webEnabled === true,
        mcp: availableMcpInventory.length > 0,
        delegation: parentAuthority ? false : input.delegationEnabled === true,
      },
      userGrant: availableCapabilities,
      workspacePermission: input.permission,
      workspaceEgressApproval:
        typeof input.requestApproval === "function"
          ? "per_call"
          : "unavailable",
    });
    const authority = createSubagentAuthorityV2({
      grantId: safeGrantId(),
      treeRootId:
        parentAuthority?.treeRootId ??
        safeTreeId(),
      runId: identity.runId,
      ...(parentAuthority ? { parentRunId: parentAuthority.runId } : {}),
      depth: parentAuthority ? 2 : 1,
      authorityRevision: 1,
      generationId: parentAuthority?.generationId ?? input.generationId,
      chatId: parentAuthority?.chatId ?? input.chatId,
      workspaceId: parentAuthority?.workspaceId ?? input.workspace.id,
      workspaceRevision:
        parentAuthority?.workspaceRevision ?? overrideWorkspaceRevision ?? workspaceBinding,
      ownerDocumentId:
        parentAuthority?.ownerDocumentId ?? input.getOwnerDocumentId?.() ?? input.ownerDocumentId,
      // Model selection binds only runtime identity and effort. Capabilities
      // above were resolved from the parent grant and are never model-dependent.
      providerFingerprint: childModel
        ? scheduledProviderFingerprint(childModel.runtime.provider)
        : parentAuthority?.providerFingerprint ?? providerBinding,
      modelFingerprint: childModel
        ? modelFingerprint(childModel.runtime)
        : parentAuthority?.modelFingerprint ?? modelBinding,
      contextRevision,
      execution: parentAuthority?.execution ?? "foreground",
      context: contextMode,
      thinkingLevel: childModel?.thinkingLevel ?? parentAuthority?.thinkingLevel ?? input.thinkingLevel,
      capabilities,
      budgets: {
        deadlineMs,
        maxTurns: Math.min(maxTurns, parentAuthority?.budgets.maxTurns ?? maxTurns),
        maxToolCalls: MAX_SUBAGENT_CHILD_TOOL_CALLS,
        maxOutputChars: Math.max(
          MAX_SUBAGENT_SUMMARY_CHARS,
          MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
        ),
        // Generation-wide tree allowance stays on the parent runtime. Pi already
        // enforces each child's own context window per request; a smaller child
        // must not shrink the shared remaining budget or clamp larger siblings.
        maxTokens: cumulativeSubagentTokenBudget(input.runtime.model.contextWindow),
        maxLaunches:
          parentAuthority?.budgets.maxLaunches ??
          MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
        maxDepth: 2,
        maxActive: (childModel?.runtime ?? input.runtime).provider.deployment === "local" ? 1 : 2,
        maxQueued: MAX_QUEUED_SUBAGENT_CHILDREN,
        maxNetworkOperations: 1,
      },
      expiresAt: Math.min(
        parentAuthority?.expiresAt ?? Number.POSITIVE_INFINITY,
        issuedAt +
          deadlineMs +
          (!parentAuthority && input.escalationsEligible === true
            ? MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS
            : 0),
      ),
    });
    authorities.set(identity.runId, authority);
    return authority;
  }

  function manifestFor(
    canonical: SubagentRunSnapshotV2,
  ): NativeSubagentPrivateRunManifestV2 {
    const authority = authorities.get(canonical.runId);
    if (
      !authority ||
      canonical.authorityRevision !== authority.authorityRevision
    ) {
      throw new Error(
        "Foreground subagent authority was not resolved before launch.",
      );
    }
    const outputSchemaDigest = outputSchemaDigests.get(canonical.runId);
    const acceptancePolicyDigest = acceptancePolicyDigests.get(canonical.runId);
    const structuredOutputStatus =
      (outputSchemaDigest !== undefined || acceptancePolicyDigest !== undefined) &&
      !SUBAGENT_V2_ACTIVE_STATES.has(canonical.state)
        ? structuredOutputStatuses.get(canonical.runId)
        : undefined;
    const acceptanceStatus = acceptanceStatuses.get(canonical.runId);
    const customAgentMeta = customAgentMetaByRunId.get(canonical.runId);
    return {
      version: 2,
      provenance: "v2_native",
      runId: canonical.runId,
      generationId: canonical.generationId,
      childId: canonical.childId,
      chatId: canonical.chatId,
      workspaceId: canonical.workspaceId,
      task: canonical.taskPreview,
      reusableAuthority: false,
      authority,
      ...(outputSchemaDigest === undefined ? {} : { outputSchemaDigest }),
      ...(structuredOutputStatus === undefined ? {} : { structuredOutputStatus }),
      ...(acceptancePolicyDigest === undefined ? {} : { acceptancePolicyDigest }),
      ...(acceptanceStatus === undefined ? {} : { acceptanceStatus }),
      ...(customAgentMeta
        ? {
            customAgentName: customAgentMeta.name,
            customAgentDigest: customAgentMeta.digest,
          }
        : {}),
    };
  }

  function canonicalSnapshot(
    snapshot: SubagentRunSnapshotV1,
  ): SubagentRunSnapshotV2 {
    const authority = authorities.get(snapshot.runId);
    if (!authority) {
      throw new Error(
        "Foreground subagent authority was not resolved before launch.",
      );
    }
    const worktreeSummary = worktreeSummaries.get(snapshot.runId);
    const acceptanceStatus = acceptanceStatuses.get(snapshot.runId);
    const watchdogStatus = watchdogStatuses.get(snapshot.runId);
    const customAgentMeta = customAgentMetaByRunId.get(snapshot.runId);
    const liveUsage = input.getRunUsage?.(snapshot.runId);
    const parsedUsage = parseSubagentRunUsageSummaryV2(liveUsage ?? usageByRunId.get(snapshot.runId));
    if (parsedUsage) {
      usageByRunId.set(snapshot.runId, parsedUsage);
    }
    const workflowMeta = workflowMetaByRunId.get(snapshot.runId);
    const hasWorkflowStart = workflowStartedRuns.has(snapshot.runId);
    const workflowTerminalMilestone = workflowTerminalMilestoneByRunId.get(snapshot.runId);
    const baseMilestones = snapshot.milestones ?? [];
    const maxLiveMilestones =
      workflowMeta !== undefined
        ? Math.max(0, MAX_SUBAGENT_MILESTONES - (hasWorkflowStart ? 3 : 2))
        : MAX_SUBAGENT_MILESTONES;
    const boundedLive = baseMilestones.slice(0, maxLiveMilestones);
    const assembledMilestones: SubagentMilestoneKind[] = [];
    if (hasWorkflowStart) assembledMilestones.push("workflow_started");
    for (const entry of boundedLive) {
      if (assembledMilestones.length < MAX_SUBAGENT_MILESTONES) {
        assembledMilestones.push(entry);
      }
    }
    if (
      verifyingMilestoneRuns.has(snapshot.runId) &&
      assembledMilestones[assembledMilestones.length - 1] !== "verifying" &&
      assembledMilestones.length < MAX_SUBAGENT_MILESTONES
    ) {
      assembledMilestones.push("verifying");
    }
    if (
      workflowTerminalMilestone &&
      assembledMilestones[assembledMilestones.length - 1] !== workflowTerminalMilestone &&
      assembledMilestones.length < MAX_SUBAGENT_MILESTONES
    ) {
      assembledMilestones.push(workflowTerminalMilestone);
    }
    const milestones =
      snapshot.milestones === undefined && assembledMilestones.length === 0
        ? undefined
        : assembledMilestones;
    const canonical = parseSubagentRunSnapshotV2({
      ...snapshot,
      ...(milestones === undefined ? {} : { milestones }),
      version: 2,
      ...(authority.parentRunId ? { parentRunId: authority.parentRunId } : {}),
      depth: authority.depth,
      execution: authority.execution,
      context: authority.context,
      authorityRevision: authority.authorityRevision,
      ...(worktreeSummary ? { worktreeSummary } : {}),
      ...(acceptanceStatus ? { acceptanceStatus } : {}),
      ...(watchdogStatus ? { watchdogStatus } : {}),
      ...(customAgentMeta ? { agentName: customAgentMeta.name } : {}),
      ...(parsedUsage ? { usage: parsedUsage } : {}),
      ...(workflowMeta ? { workflow: workflowMeta } : {}),
    });
    if (!canonical) {
      throw new Error(
        "Foreground subagent snapshot could not enter canonical V2 storage.",
      );
    }
    return canonical;
  }

  function enqueueControlPersistence(
    canonical: SubagentRunSnapshotV2,
    manifest: NativeSubagentPrivateRunManifestV2,
  ): void {
    const operation = () =>
      input.store.upsert(canonical, manifest).then(() => {
        const previous = lastCanonicalSnapshots.get(canonical.runId);
        if (!previous || canonical.revision >= previous.revision) {
          lastCanonicalSnapshots.set(canonical.runId, canonical);
        }
      });
    const result = controlPersistenceTail.then(operation, operation);
    controlPersistenceTail = result.then(
      () => undefined,
      (error) => {
        controlPersistenceError ??= error;
      },
    );
  }

  return {
    /** Main-owned authority preflight called before projector or child construction. */
    async prepareRun(value: {
      identity: SubagentRunIdentity;
      task: SubagentTaskRequest;
      contextMode: "fresh" | "fork";
      contextRevision: string;
      deadlineMs: number;
      requestedCapabilities?: SubagentRequestedCapabilities;
      parentAuthority?: SubagentAuthorityV2;
      childModel?: SubagentChildModelBinding;
      batchConcurrentWriters?: number;
      customAgentName?: string;
      customAgentDigest?: string;
      implicitImplementerWrite?: boolean;
      implicitImplementerShell?: boolean;
      workflowMeta?: SubagentWorkflowMetaV1;
      externalLaneWorkspace?: {
        readonly workspace: Workspace;
        readonly summary?: SubagentWorktreeSummary;
      };
      signal?: AbortSignal;
      stop(reason?: Error): void;
      steer?(instruction: string): Promise<void> | void;
    }) {
      void value.task;
      const requestedCapabilities = value.requestedCapabilities ?? {
        workspaceRead: true,
        workspaceWrite: false,
        shell: false,
        web: false,
        mcp: [],
        delegate: false,
      };
      if (
        value.workflowMeta !== undefined &&
        value.task.role !== "implementer" &&
        (requestedCapabilities.workspaceWrite || requestedCapabilities.shell === true)
      ) {
        throw new Error(
          `Pipeline stage role "${value.task.role}" cannot request workspaceWrite or shell capabilities.`,
        );
      }
      if (value.task.role === "implementer" && requestedCapabilities.delegate === true) {
        throw new Error("An implementer cannot request delegation.");
      }
      if (value.parentAuthority && requestedCapabilities.delegate === true) {
        throw new Error("A depth-2 subagent cannot request delegation.");
      }
      if (
        requestedCapabilities.delegate === true &&
        (!input.delegationEnabled ||
          input.store.selection !== "v2" ||
          value.parentAuthority)
      ) {
        throw new Error(
          "Requested subagent delegation capability is unavailable.",
        );
      }
      // V1 rollback never mints V2 authority, so the child could only receive
      // read tools. Refuse the coding role instead of launching a lane that
      // cannot perform its advertised write or shell work.
      if (input.store.selection === "v1" && value.task.role === "implementer") {
        throw new Error("The implementer role is unavailable during V1 rollback.");
      }
      const implicitImplementer = value.task.role === "implementer" &&
        value.task.capabilities === undefined &&
        requestedCapabilities.workspaceRead &&
        !requestedCapabilities.web &&
        requestedCapabilities.mcp.length === 0 &&
        (requestedCapabilities.mcpMutations?.length ?? 0) === 0 &&
        requestedCapabilities.delegate !== true;
      const implicitImplementerWrite =
        implicitImplementer || value.implicitImplementerWrite === true;
      const implicitImplementerShell =
        implicitImplementer || value.implicitImplementerShell === true;
      if (
        input.store.selection === "v1" &&
        (!requestedCapabilities.workspaceRead ||
          requestedCapabilities.workspaceWrite ||
          requestedCapabilities.shell === true ||
          requestedCapabilities.delegate === true ||
          requestedCapabilities.web ||
          requestedCapabilities.mcp.length > 0 ||
          (requestedCapabilities.mcpMutations?.length ?? 0) > 0)
      ) {
        throw new Error(
          "Requested subagent capabilities are unavailable during V1 rollback.",
        );
      }
      if (
        requestedCapabilities.workspaceWrite && !implicitImplementerWrite &&
        (input.writeEnabled !== true ||
          (input.generationPermission !== undefined && input.generationPermission !== "ask" && input.generationPermission !== "full") ||
          (input.permission !== "ask" && input.permission !== "full") ||
          typeof input.requestApproval !== "function" ||
          typeof input.currentWorkspace !== "function" ||
          typeof input.validateWorkspace !== "function")
      ) {
        throw new Error(
          "Requested subagent workspace-write capability is unavailable.",
        );
      }
      if (
        requestedCapabilities.shell === true && !implicitImplementerShell &&
        (input.shellEnabled !== true ||
          (input.generationPermission !== undefined && input.generationPermission !== "ask" && input.generationPermission !== "full") ||
          !input.shellBinary ||
          input.permission === "none" ||
          !input.requestApproval ||
          !input.currentWorkspace ||
          !input.validateWorkspace)
      ) {
        throw new Error("Requested subagent shell capability is unavailable.");
      }
      if (
        (requestedCapabilities.mcpMutations?.length ?? 0) > 0 &&
        (input.mcpMutationsEnabled !== true ||
          !input.mcpMutationHost ||
          !input.requestApproval)
      ) {
        throw new Error(
          "Requested subagent MCP mutation capability is unavailable.",
        );
      }
      let allocatedWorktree: SubagentWorktreeAllocationResult | undefined;
      const inheritedWorktree = value.parentAuthority
        ? allocatedWorktrees.get(value.parentAuthority.runId)
        : undefined;
      let worktreeWarning: string | undefined;
      if (input.store.selection === "v2") {
        if (value.parentAuthority) {
          if (!input.currentWorkspace || !input.validateWorkspace) {
            throw new Error(
              "Nested subagent workspace revalidation is unavailable.",
            );
          }
          const currentWorkspace = await input.currentWorkspace(
            value.parentAuthority.workspaceId,
          );
          if (inheritedWorktree) {
            if (
              !currentWorkspace ||
              subagentWorkspaceRevisionV2(currentWorkspace) !== workspaceBinding
            ) {
              throw new Error(
                "Nested subagent workspace authority changed before preparation.",
              );
            }
            await input.validateWorkspace(currentWorkspace);
            const effectiveParentWorkspace: Workspace = {
              ...currentWorkspace,
              folderPath: inheritedWorktree.worktreeRoot,
              managedWorktree: { ...inheritedWorktree.record.managedWorktree },
            };
            if (
              subagentWorkspaceRevisionV2(effectiveParentWorkspace) !==
              value.parentAuthority.workspaceRevision
            ) {
              throw new Error(
                "Nested subagent workspace authority changed before preparation.",
              );
            }
            await input.worktreeManager?.validateAllocatedWorktree(
              effectiveParentWorkspace,
            );
          } else {
            if (
              !currentWorkspace ||
              subagentWorkspaceRevisionV2(currentWorkspace) !==
                value.parentAuthority.workspaceRevision
            ) {
              throw new Error(
                "Nested subagent workspace authority changed before preparation.",
              );
            }
            await input.validateWorkspace(currentWorkspace);
          }
        }
        if (!value.parentAuthority && !value.externalLaneWorkspace && input.worktreeManager) {
          const isWriter =
            requestedCapabilities.workspaceWrite === true ||
            requestedCapabilities.shell === true ||
            value.task.role === "implementer";
          const batchConcurrentWriters = value.batchConcurrentWriters ?? 1;
          const needsGitProbe =
            Boolean(input.workspace.folderPath) &&
            (value.task.worktree?.mode === "isolated" ||
              (isWriter && batchConcurrentWriters >= 2 && value.task.worktree?.mode !== "none"));
          const isGitRepo =
            needsGitProbe && input.workspace.folderPath
              ? await input.worktreeManager.isGitRepository(input.workspace.folderPath)
              : false;
          const isolation = decideSubagentWorktreeIsolation({
            execution: "foreground",
            role: value.task.role,
            capabilities: {
              workspaceWrite: requestedCapabilities.workspaceWrite,
              shell: requestedCapabilities.shell,
            },
            batchConcurrentWriters,
            requestedMode: value.task.worktree?.mode,
            isGitRepo,
            worktreeEnabled: input.worktreeEnabled,
          });
          worktreeWarning = isolation.warning;
          if (isolation.mode === "isolated") {
            allocatedWorktree = await input.worktreeManager.allocateForRun({
              runId: value.identity.runId,
              chatId: input.chatId,
              workspace: input.workspace,
              signal: value.signal,
            });
            allocatedWorktrees.set(value.identity.runId, allocatedWorktree);
            worktreeSummaries.set(value.identity.runId, allocatedWorktree.summary);
          }
        }
        if (value.externalLaneWorkspace?.summary) {
          worktreeSummaries.set(value.identity.runId, value.externalLaneWorkspace.summary);
        }
        if (value.workflowMeta) {
          const parsedWorkflow = parseSubagentWorkflowMetaV1(value.workflowMeta);
          if (!parsedWorkflow) {
            throw new Error("Invalid workflow metadata on subagent stage preparation.");
          }
          workflowMetaByRunId.set(value.identity.runId, parsedWorkflow);
          if (parsedWorkflow.stageIndex === 0) {
            workflowStartedRuns.add(value.identity.runId);
          }
        }
        const activeWorktreeForAuthority = allocatedWorktree ?? inheritedWorktree;
        const authorityWorkspaceOverride =
          value.externalLaneWorkspace?.workspace ??
          activeWorktreeForAuthority?.effectiveWorkspace;
        try {
          await input.store.reserveRun(value.identity.runId);
        } catch (error) {
          workflowMetaByRunId.delete(value.identity.runId);
          workflowStartedRuns.delete(value.identity.runId);
          if (allocatedWorktree && input.worktreeManager) {
            allocatedWorktrees.delete(value.identity.runId);
            worktreeSummaries.delete(value.identity.runId);
            await input.worktreeManager
              .rollbackPreLaunch(value.identity.runId)
              .catch(() => undefined);
          }
          throw error;
        }
        try {
          const authority = prepareAuthority(
            value.identity,
            value.contextMode,
            value.contextRevision,
            value.deadlineMs,
            value.task.maxTurns ?? MAX_SUBAGENT_CHILD_TURNS,
            requestedCapabilities,
            value.parentAuthority,
            value.childModel,
            authorityWorkspaceOverride
              ? subagentWorkspaceRevisionV2(authorityWorkspaceOverride)
              : undefined,
            Boolean(value.workflowMeta && value.task.role !== "implementer"),
          );
          if (value.task.outputSchema !== undefined) {
            outputSchemaDigests.set(
              value.identity.runId,
              subagentOutputSchemaDigest(value.task.outputSchema),
            );
          }
          if (value.customAgentName && value.customAgentDigest) {
            customAgentMetaByRunId.set(value.identity.runId, {
              name: value.customAgentName,
              digest: value.customAgentDigest,
            });
          }
          const plannedRoot =
            activeWorktreeForAuthority?.worktreeRoot ?? input.workspace.folderPath;
          const willWireAcceptanceHostShell = Boolean(
            input.shellEnabled === true &&
              input.shellBinary &&
              input.requestApproval &&
              input.currentWorkspace &&
              input.validateWorkspace &&
              input.store.selection === "v2" &&
              plannedRoot,
          );
          if (
            !value.parentAuthority &&
            (input.acceptanceGatesEnabled ?? true) &&
            subagentAcceptanceGatesEnabled()
          ) {
            const acceptancePolicy = resolveSubagentAcceptancePolicy({
              role: value.task.role,
              execution: "foreground",
              capabilities: authority.capabilities,
              spec: value.task.acceptance,
              enabled: true,
            });
            if (
              (acceptancePolicy.mode !== "none" || acceptancePolicy.reviewRequired) &&
              (acceptancePolicy.explicit ||
                willWireAcceptanceHostShell ||
                input.acceptanceReviewerAvailable === true)
            ) {
              acceptancePolicyDigests.set(
                value.identity.runId,
                acceptancePolicy.policyDigest,
              );
            }
          }
        } catch (error) {
          input.store.releaseRunReservation(value.identity.runId);
          if (allocatedWorktree && input.worktreeManager) {
            allocatedWorktrees.delete(value.identity.runId);
            worktreeSummaries.delete(value.identity.runId);
            await input.worktreeManager
              .rollbackPreLaunch(value.identity.runId)
              .catch(() => undefined);
          }
          throw error;
        }
      }
      const activeWorktree = allocatedWorktree ?? inheritedWorktree;
      const effectiveWorkspace =
        value.externalLaneWorkspace?.workspace ??
        activeWorktree?.effectiveWorkspace ??
        input.workspace;
      const effectiveWorkspaceRoot =
        value.externalLaneWorkspace?.workspace.folderPath ??
        activeWorktree?.worktreeRoot ??
        input.workspace.folderPath;
      const liveWorkspaceForRun = async (workspaceId: string): Promise<Workspace | undefined> => {
        if (!input.currentWorkspace) return undefined;
        const currentParent = await input.currentWorkspace(workspaceId);
        if (!currentParent) return undefined;
        if (value.externalLaneWorkspace) {
          return {
            ...currentParent,
            folderPath: value.externalLaneWorkspace.workspace.folderPath,
            ...(value.externalLaneWorkspace.workspace.managedWorktree
              ? { managedWorktree: { ...value.externalLaneWorkspace.workspace.managedWorktree } }
              : {}),
          };
        }
        if (!activeWorktree) return currentParent;
        return {
          ...currentParent,
          folderPath: activeWorktree.worktreeRoot,
          managedWorktree: { ...activeWorktree.record.managedWorktree },
        };
      };
      const validateWorkspaceForRun = async (candidate: Workspace): Promise<void> => {
        if (
          (activeWorktree || value.externalLaneWorkspace?.workspace.managedWorktree) &&
          input.worktreeManager
        ) {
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
      preparedRuns.set(value.identity.runId, {
        stop: value.stop,
        ...(value.steer ? { steer: value.steer } : {}),
        controlRegistered: false,
      });
      return {
        authority: authorities.get(value.identity.runId),
        ...(activeWorktree
          ? {
              workspaceRoot: activeWorktree.worktreeRoot,
              hasAllocatedWorktree: true,
              worktreeSummary: activeWorktree.summary,
            }
          : {}),
        ...(worktreeWarning ? { worktreeWarning } : {}),
        markDetached: () => {
          // Hand worktree finalization ownership over to the background runtime
          // so foreground completion never removes or double-finalizes it.
          allocatedWorktrees.delete(value.identity.runId);
        },
        revalidateAuthority: async () => {
          const authority = authorities.get(value.identity.runId);
          if (
            !authority ||
            revokedRuns.has(value.identity.runId) ||
            authority.expiresAt <= now()
          ) {
            throw new Error(
              "Subagent authority was revoked before provider dispatch.",
            );
          }
          if (value.parentAuthority) {
            const parent = authorities.get(value.parentAuthority.runId);
            if (
              !parent ||
              revokedRuns.has(parent.runId) ||
              JSON.stringify(parent) !==
                JSON.stringify(value.parentAuthority) ||
              parent.expiresAt <= now() ||
              !input.currentWorkspace ||
              !input.validateWorkspace
            ) {
              throw new Error(
                "Nested subagent parent authority was revoked before dispatch.",
              );
            }
            const workspace = await input.currentWorkspace(parent.workspaceId);
            if (inheritedWorktree) {
              if (
                !workspace ||
                subagentWorkspaceRevisionV2(workspace) !== workspaceBinding
              ) {
                throw new Error(
                  "Nested subagent workspace authority changed before dispatch.",
                );
              }
              await input.validateWorkspace(workspace);
              const effectiveParentWorkspace: Workspace = {
                ...workspace,
                folderPath: inheritedWorktree.worktreeRoot,
                managedWorktree: { ...inheritedWorktree.record.managedWorktree },
              };
              if (
                subagentWorkspaceRevisionV2(effectiveParentWorkspace) !==
                parent.workspaceRevision
              ) {
                throw new Error(
                  "Nested subagent workspace authority changed before dispatch.",
                );
              }
              await input.worktreeManager?.validateAllocatedWorktree(
                effectiveParentWorkspace,
              );
            } else {
              if (
                !workspace ||
                subagentWorkspaceRevisionV2(workspace) !==
                  parent.workspaceRevision
              ) {
                throw new Error(
                  "Nested subagent workspace authority changed before dispatch.",
                );
              }
              await input.validateWorkspace(workspace);
            }
          }
          return authority;
        },
        currentAuthority: () =>
          revokedRuns.has(value.identity.runId)
            ? undefined
            : authorities.get(value.identity.runId),
        consumeNetworkOperation: (authority: SubagentAuthorityV2) =>
          networkBudgets.consume(authority),
        prepareOutboundApproval: (
          bindings: readonly SubagentOutboundToolBindingV2[],
        ) => {
          const authority = authorities.get(value.identity.runId);
          if (
            !authority ||
            revokedRuns.has(value.identity.runId) ||
            !input.requestApproval
          ) {
            throw new Error("Subagent outbound approval is unavailable.");
          }
          return createSubagentOutboundApprovalBrokerV2({
            authority,
            childId: value.identity.childId,
            tools: bindings,
            ledger: approvals,
            currentAuthority: (runId) =>
              revokedRuns.has(runId) ? undefined : authorities.get(runId),
            requestApproval: input.requestApproval,
            now,
          });
        },
        prepareWorkspaceWriteApproval: (
          bindings: readonly SubagentWorkspaceWriteToolBindingV2[],
          runSignal?: AbortSignal,
        ) => {
          const authority = authorities.get(value.identity.runId);
          if (
            !authority ||
            revokedRuns.has(value.identity.runId) ||
            !input.requestApproval ||
            !input.currentWorkspace ||
            !input.validateWorkspace
          ) {
            throw new Error(
              "Subagent workspace-write approval is unavailable.",
            );
          }
          if (!effectiveWorkspaceRoot) {
            throw new Error("Subagent workspace root is unavailable.");
          }
          return createSubagentWorkspaceWriteApprovalBrokerV2({
            authority,
            childId: value.identity.childId,
            childLabel: value.task.label,
            workspace: effectiveWorkspace,
            parentPermission: input.generationPermission === "full" ? "full" :
              input.generationPermission === undefined ? input.permission : "ask",
            workspaceRoot: effectiveWorkspaceRoot,
            bindings,
            binary: input.fileMutatorBinary,
            ledger: approvals,
            currentAuthority: (runId) =>
              revokedRuns.has(runId) ? undefined : authorities.get(runId),
            currentWorkspace: liveWorkspaceForRun,
            validateWorkspace: validateWorkspaceForRun,
            requestApproval: input.requestApproval,
            runSignal,
            implementerRunGrant: value.task.role === "implementer",
            registry: input.workspaceOperationRegistry,
            now,
          });
        },
        prepareMcpMutationApproval: (
          bindings: readonly SubagentMcpMutationBindingV2[],
          runSignal?: AbortSignal,
        ) => {
          const authority = authorities.get(value.identity.runId);
          if (
            !authority ||
            revokedRuns.has(value.identity.runId) ||
            input.mcpMutationsEnabled !== true ||
            !input.mcpMutationHost ||
            !input.requestApproval ||
            input.store.selection !== "v2"
          ) {
            throw new Error("Subagent MCP mutation approval is unavailable.");
          }
          return createSubagentMcpMutationBrokerV2({
            authority,
            childId: value.identity.childId,
            childLabel: value.task.label,
            bindings,
            ledger: approvals,
            journal: input.store,
            host: input.mcpMutationHost,
            currentAuthority: (runId) =>
              revokedRuns.has(runId) ? undefined : authorities.get(runId),
            consumeNetworkOperation: (current) =>
              networkBudgets.consume(current),
            requestApproval: input.requestApproval,
            findPriorUnknownEffect: async (query) => {
              const effects = await input.store.listEffectsByChat(query.chatId);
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
        prepareShellApproval: (
          bindings: readonly SubagentShellToolBindingV2[],
          runSignal?: AbortSignal,
        ) => {
          const authority = authorities.get(value.identity.runId);
          if (
            !authority ||
            revokedRuns.has(value.identity.runId) ||
            input.shellEnabled !== true ||
            !input.shellBinary ||
            !input.requestApproval ||
            !input.currentWorkspace ||
            !input.validateWorkspace ||
            input.store.selection !== "v2" ||
            bindings.length !== 1 ||
            bindings[0]?.toolName !== "run_command" ||
            !effectiveWorkspaceRoot
          ) {
            throw new Error("Subagent shell approval is unavailable.");
          }
          const grantPermission =
            effectiveWorkspace.permission === "full" &&
            (input.generationPermission === "full" ||
              (input.generationPermission === undefined && input.permission === "full"))
              ? "full"
              : "ask";
          const sharedShellGrant =
            value.task.role === "implementer"
              ? (implementerShellGrants.get(value.identity.runId) ??
                (() => {
                  const created = new SubagentRunGrantV2(authority, grantPermission, runSignal, now);
                  implementerShellGrants.set(value.identity.runId, created);
                  return created;
                })())
              : undefined;
          return createSubagentShellBrokerV2({
            authority,
            childId: value.identity.childId,
            childLabel: value.task.label,
            workspace: effectiveWorkspace,
            parentPermission: input.generationPermission === "full" ? "full" :
              input.generationPermission === undefined ? input.permission : "ask",
            workspaceRoot: effectiveWorkspaceRoot,
            ledger: approvals,
            journal: input.store,
            currentAuthority: (runId) =>
              revokedRuns.has(runId) ? undefined : authorities.get(runId),
            currentWorkspace: liveWorkspaceForRun,
            validateWorkspace: validateWorkspaceForRun,
            requestApproval: input.requestApproval,
            binary: input.shellBinary,
            runSignal,
            implementerRunGrant: value.task.role === "implementer",
            preGrantedRunGrant: sharedShellGrant,
            registry: input.workspaceOperationRegistry,
            now,
            randomUUID: allocateUuid,
          });
        },
        ...(input.shellEnabled === true &&
        input.shellBinary &&
        input.requestApproval &&
        input.currentWorkspace &&
        input.validateWorkspace &&
        input.store.selection === "v2" &&
        effectiveWorkspaceRoot
          ? {
              acceptanceHostShell: {
                workspace: effectiveWorkspace,
                parentPermission:
                  input.generationPermission === "full"
                    ? ("full" as const)
                    : input.generationPermission === undefined
                      ? input.permission
                      : ("ask" as const),
                ledger: approvals,
                journal: input.store,
                currentAuthority: (runId: string) =>
                  revokedRuns.has(runId) ? undefined : authorities.get(runId),
                currentWorkspace: liveWorkspaceForRun,
                validateWorkspace: validateWorkspaceForRun,
                requestApproval: input.requestApproval,
                get preGrantedShellRunGrant() {
                  return implementerShellGrants.get(value.identity.runId);
                },
                binary: input.shellBinary,
                registry: input.workspaceOperationRegistry,
                now,
                randomUUID: allocateUuid,
              },
            }
          : {}),
        recordAcceptanceProgress: (update: {
          readonly policyDigest?: string;
          readonly milestone?: SubagentMilestoneKind;
          readonly acceptanceStatus?: SubagentAcceptanceStatus;
          readonly watchdogStatus?: SubagentWatchdogStatus;
        }) => {
          // Never mutate immutable acceptancePolicyDigest after prepareRun/initial manifest write.
          if (update.milestone === "verifying") {
            verifyingMilestoneRuns.add(value.identity.runId);
          }
          if (update.acceptanceStatus) {
            acceptanceStatuses.set(value.identity.runId, update.acceptanceStatus);
          }
          if (update.watchdogStatus) {
            watchdogStatuses.set(value.identity.runId, update.watchdogStatus);
          }
        },
        updateWorkflowProgress: (update: {
          readonly workflowMeta?: SubagentWorkflowMetaV1;
          readonly milestone?: "stage_completed" | "lane_blocked";
          readonly worktreeSummary?: SubagentWorktreeSummary;
        }) => {
          if (update.workflowMeta) {
            const parsedWorkflow = parseSubagentWorkflowMetaV1(update.workflowMeta);
            if (parsedWorkflow) {
              workflowMetaByRunId.set(value.identity.runId, parsedWorkflow);
            }
          }
          if (update.milestone) {
            workflowTerminalMilestoneByRunId.set(value.identity.runId, update.milestone);
          }
          if (update.worktreeSummary) {
            worktreeSummaries.set(value.identity.runId, update.worktreeSummary);
          }
        },
        recordAcceptance: async (record: SubagentAcceptanceRecordV2) => {
          acceptanceStatuses.set(record.runId, record.status);
          if (input.store.selection === "v2") {
            await input.store.upsertAcceptanceRecord?.(record);
          }
        },
        abortPreparation: async () => {
          revokeAuthority(value.identity.runId);
          approvals.cancelRun(value.identity.runId);
          const prepared = preparedRuns.get(value.identity.runId);
          if (prepared?.controlRegistered) {
            input.control?.unregisterPrepared(
              value.identity.runId,
              input.getOwnerDocumentId?.() ?? input.ownerDocumentId,
            );
          }
          preparedRuns.delete(value.identity.runId);
          authorities.delete(value.identity.runId);
          outputSchemaDigests.delete(value.identity.runId);
          structuredOutputStatuses.delete(value.identity.runId);
          acceptancePolicyDigests.delete(value.identity.runId);
          acceptanceStatuses.delete(value.identity.runId);
          watchdogStatuses.delete(value.identity.runId);
          customAgentMetaByRunId.delete(value.identity.runId);
          usageByRunId.delete(value.identity.runId);
          workflowMetaByRunId.delete(value.identity.runId);
          workflowStartedRuns.delete(value.identity.runId);
          workflowTerminalMilestoneByRunId.delete(value.identity.runId);
          verifyingMilestoneRuns.delete(value.identity.runId);
          implementerShellGrants.delete(value.identity.runId);
          if (allocatedWorktrees.delete(value.identity.runId) && input.worktreeManager) {
            worktreeSummaries.delete(value.identity.runId);
            await input.worktreeManager
              .rollbackPreLaunch(value.identity.runId)
              .catch(() => undefined);
          }
          input.store.releaseRunReservation(value.identity.runId);
        },
        complete: async (result?: SubagentTaskResult) => {
          revokeAuthority(value.identity.runId);
          approvals.cancelRun(value.identity.runId);
          implementerShellGrants.delete(value.identity.runId);
          if (
            result?.structuredOutputStatus !== undefined &&
            (outputSchemaDigests.has(value.identity.runId) ||
              acceptancePolicyDigests.has(value.identity.runId))
          ) {
            structuredOutputStatuses.set(value.identity.runId, result.structuredOutputStatus);
          }
          if (result?.acceptanceStatus !== undefined) {
            acceptanceStatuses.set(value.identity.runId, result.acceptanceStatus);
          }
          if (result?.watchdogStatus !== undefined) {
            watchdogStatuses.set(value.identity.runId, result.watchdogStatus);
          }
          if (result?.usage !== undefined) {
            const parsedUsage = parseSubagentRunUsageSummaryV2(result.usage);
            if (parsedUsage) {
              usageByRunId.set(value.identity.runId, parsedUsage);
            }
          }
          if (allocatedWorktrees.delete(value.identity.runId) && input.worktreeManager) {
            const finalized = await input.worktreeManager
              .finalizeWorktree(value.identity.runId)
              .catch(() => undefined);
            if (finalized) {
              worktreeSummaries.set(value.identity.runId, finalized);
            }
          }
          return input.control?.stateForRun(
            value.identity.runId,
            input.getOwnerDocumentId?.() ?? input.ownerDocumentId,
          ) === "stopped"
            ? ("stopped" as const)
            : ("accepted" as const);
        },
      };
    },

    /** Host-only broker seam for later privileged phases and stop revocation. */
    approvals,

    /** Projector assertion: preflight, rather than projection, owns grants. */
    prepare(snapshot: SubagentRunSnapshotV1): void {
      if (input.store.selection === "v2" && !authorities.has(snapshot.runId)) {
        throw new Error(
          "Foreground subagent authority was not resolved before projection.",
        );
      }
      if (input.store.selection !== "v2" || !input.control) return;
      const prepared = preparedRuns.get(snapshot.runId);
      if (!prepared || prepared.controlRegistered) {
        throw new Error(
          "Foreground subagent control preparation is unavailable.",
        );
      }
      const canonical = canonicalSnapshot(snapshot);
      input.control.register({
        snapshot: canonical,
        ownerDocumentId: input.getOwnerDocumentId?.() ?? input.ownerDocumentId,
        revokeApprovals: () => {
          revokeAuthority(snapshot.runId);
          approvals.cancelRun(snapshot.runId);
        },
        stop: (reason) => prepared.stop(reason),
        ...(prepared.steer
          ? { steer: (instruction: string) => prepared.steer!(instruction) }
          : {}),
        settle: async () => {
          if (!input.settleControlSnapshots) {
            throw new Error("Subagent control durability is unavailable.");
          }
          await input.settleControlSnapshots();
        },
        ...(input.currentControlSnapshot
          ? {
              currentSnapshot: () =>
                canonicalSnapshot(
                  input.currentControlSnapshot!(snapshot.runId),
                ),
            }
          : {}),
        onSnapshot: (controlSnapshot) => {
          if (controlSnapshot.state !== "stopped") return;
          if (!input.applyControlSnapshot || !input.settleControlSnapshots) {
            throw new Error("Subagent control projection is unavailable.");
          }
          const projected = input.applyControlSnapshot(controlSnapshot);
          void input.settleControlSnapshots().then(
            () => input.onControlSnapshot?.(projected),
            () => undefined,
          );
        },
      });
      prepared.controlRegistered = true;
    },

    async upsert(snapshot: SubagentRunSnapshotV1): Promise<void> {
      if (input.store.selection === "v1") {
        await input.store.upsert(snapshot);
        return;
      }
      const canonical = canonicalSnapshot(snapshot);
      await input.store.upsert(canonical, manifestFor(canonical));
      const previous = lastCanonicalSnapshots.get(canonical.runId);
      if (!previous || canonical.revision >= previous.revision) {
        lastCanonicalSnapshots.set(canonical.runId, canonical);
      }
      const prepared = preparedRuns.get(snapshot.runId);
      if (prepared?.controlRegistered && snapshot.revision > 1) {
        input.control?.update(snapshot.runId, canonical);
      }
    },

    rendererSnapshot(snapshot: SubagentRunSnapshotV1): SubagentRunSnapshot {
      return input.store.selection === "v2"
        ? canonicalSnapshot(snapshot)
        : structuredClone(snapshot);
    },

    /**
     * Synchronously sanitize a private control transition for renderer use and
     * enqueue its canonical write. Call `flushControlPersistence` before an IPC
     * action acknowledges that transition.
     */
    projectControlSnapshot(
      snapshot: SubagentRunSnapshotV2,
    ): SubagentRunSnapshotV1 {
      if (input.store.selection !== "v2") {
        throw new Error("V2 subagent control is unavailable during rollback.");
      }
      const canonical = parseSubagentRunSnapshotV2(snapshot);
      if (!canonical) throw new Error("Invalid subagent control snapshot.");
      const projected = adaptSubagentRunSnapshotV2ToV1(canonical);
      if (!projected) {
        throw new Error(
          "Subagent control snapshot could not be projected safely.",
        );
      }
      enqueueControlPersistence(canonical, manifestFor(canonical));
      return projected;
    },

    async flushControlPersistence(): Promise<void> {
      await controlPersistenceTail;
      if (controlPersistenceError) throw controlPersistenceError;
    },

    /**
     * Persist a terminal skipped downstream workflow stage directly to the V2
     * store without allocating child runtime, tools, or live authority.
     */
    async persistSkippedWorkflowStage(stage: {
      readonly runId: string;
      readonly groupId: string;
      readonly childId: string;
      readonly role: SubagentTaskRequest["role"];
      readonly label: string;
      readonly taskPreview: string;
      readonly activity: string;
      readonly workflowMeta: SubagentWorkflowMetaV1;
    }): Promise<SubagentRunSnapshotV2 | undefined> {
      if (input.store.selection !== "v2") return undefined;
      const parsedWorkflow = parseSubagentWorkflowMetaV1(stage.workflowMeta);
      if (!parsedWorkflow) {
        throw new Error("Invalid workflow metadata for skipped stage.");
      }
      const at = now();
      const safeLabel =
        boundedUnicodePrefix(
          sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(stage.label)).trim(),
          120,
        ) || "Skipped stage";
      const safeTaskPreview =
        boundedUnicodePrefix(
          sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(stage.taskPreview)).trim(),
          240,
        ) || safeLabel;
      const safeActivity =
        boundedUnicodePrefix(
          sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(stage.activity)).trim(),
          160,
        ) || "Skipped";
      const canonical = parseSubagentRunSnapshotV2({
        version: 2,
        runId: stage.runId,
        groupId: stage.groupId,
        generationId: input.generationId,
        childId: stage.childId,
        chatId: input.chatId,
        workspaceId: input.workspace.id,
        revision: 1,
        role: stage.role,
        label: safeLabel,
        taskPreview: safeTaskPreview,
        state: "stopped",
        activity: safeActivity,
        startedAt: at,
        updatedAt: at,
        finishedAt: at,
        modelId: input.runtime.model.id,
        providerId: input.runtime.provider.id,
        thinkingLevel: input.thinkingLevel,
        modelSelection: "inherited",
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: ["stage_skipped"],
        warnings: [],
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: 1,
        workflow: parsedWorkflow,
      });
      if (!canonical) {
        throw new Error("Skipped workflow stage snapshot failed validation.");
      }
      // Inert, immediately-expired zero-capability manifest authority (reusableAuthority: false).
      const inertAuthority = createSubagentAuthorityV2({
        runId: stage.runId,
        grantId: safeGrantId(),
        treeRootId: safeTreeId(),
        generationId: input.generationId,
        chatId: input.chatId,
        workspaceId: input.workspace.id,
        workspaceRevision: workspaceBinding,
        ownerDocumentId: input.getOwnerDocumentId?.() ?? input.ownerDocumentId,
        providerFingerprint: providerBinding,
        modelFingerprint: modelBinding,
        thinkingLevel: input.thinkingLevel,
        depth: 1,
        execution: "foreground",
        context: "fresh",
        contextRevision: "skipped-stage",
        authorityRevision: 1,
        expiresAt: Math.max(1, at + 1),
        capabilities: {
          workspaceRead: false,
          workspaceWrite: false,
          shell: false,
          web: false,
          delegation: false,
          mcp: [],
        },
        budgets: {
          maxDepth: 1,
          maxTurns: 1,
          maxToolCalls: 1,
          maxOutputChars: 1_000,
          maxTokens: 1_000,
          maxNetworkOperations: 1,
          deadlineMs: 1_000,
          maxLaunches: 1,
          maxActive: 1,
          maxQueued: 1,
        },
      });
      await input.store.reserveRun(stage.runId);
      try {
        await input.store.upsert(canonical, {
          version: 2,
          provenance: "v2_native",
          runId: canonical.runId,
          generationId: canonical.generationId,
          childId: canonical.childId,
          chatId: canonical.chatId,
          workspaceId: canonical.workspaceId,
          task: canonical.taskPreview,
          reusableAuthority: false,
          authority: inertAuthority,
        });
      } catch (error) {
        input.store.releaseRunReservation(stage.runId);
        throw error;
      }
      return canonical;
    },

    /**
     * Persist a terminal reused workflow stage directly to the V2 store with the
     * `"stage_reused"` milestone and inert non-reusable manifest authority.
     */
    async persistReusedWorkflowStage(stage: {
      readonly runId: string;
      readonly groupId: string;
      readonly childId: string;
      readonly role: SubagentTaskRequest["role"];
      readonly label: string;
      readonly taskPreview: string;
      readonly activity: string;
      readonly workflowMeta: SubagentWorkflowMetaV1;
    }): Promise<SubagentRunSnapshotV2 | undefined> {
      if (input.store.selection !== "v2") return undefined;
      const parsedWorkflow = parseSubagentWorkflowMetaV1(stage.workflowMeta);
      if (!parsedWorkflow) {
        throw new Error("Invalid workflow metadata for reused stage.");
      }
      const at = now();
      const safeLabel =
        boundedUnicodePrefix(
          sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(stage.label)).trim(),
          120,
        ) || "Reused stage";
      const safeTaskPreview =
        boundedUnicodePrefix(
          sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(stage.taskPreview)).trim(),
          240,
        ) || safeLabel;
      const safeActivity =
        boundedUnicodePrefix(
          sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(stage.activity)).trim(),
          160,
        ) || "Reused verified stage";
      const canonical = parseSubagentRunSnapshotV2({
        version: 2,
        runId: stage.runId,
        groupId: stage.groupId,
        generationId: input.generationId,
        childId: stage.childId,
        chatId: input.chatId,
        workspaceId: input.workspace.id,
        revision: 1,
        role: stage.role,
        label: safeLabel,
        taskPreview: safeTaskPreview,
        state: "completed",
        activity: safeActivity,
        startedAt: at,
        updatedAt: at,
        finishedAt: at,
        modelId: input.runtime.model.id,
        providerId: input.runtime.provider.id,
        thinkingLevel: input.thinkingLevel,
        modelSelection: "inherited",
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: ["stage_reused"],
        warnings: [],
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: 1,
        workflow: parsedWorkflow,
      });
      if (!canonical) {
        throw new Error("Reused workflow stage snapshot failed validation.");
      }
      const inertAuthority = createSubagentAuthorityV2({
        runId: stage.runId,
        grantId: safeGrantId(),
        treeRootId: safeTreeId(),
        generationId: input.generationId,
        chatId: input.chatId,
        workspaceId: input.workspace.id,
        workspaceRevision: workspaceBinding,
        ownerDocumentId: input.getOwnerDocumentId?.() ?? input.ownerDocumentId,
        providerFingerprint: providerBinding,
        modelFingerprint: modelBinding,
        thinkingLevel: input.thinkingLevel,
        depth: 1,
        execution: "foreground",
        context: "fresh",
        contextRevision: "reused-stage",
        authorityRevision: 1,
        expiresAt: Math.max(1, at + 1),
        capabilities: {
          workspaceRead: false,
          workspaceWrite: false,
          shell: false,
          web: false,
          delegation: false,
          mcp: [],
        },
        budgets: {
          maxDepth: 1,
          maxTurns: 1,
          maxToolCalls: 1,
          maxOutputChars: 1_000,
          maxTokens: 1_000,
          maxNetworkOperations: 1,
          deadlineMs: 1_000,
          maxLaunches: 1,
          maxActive: 1,
          maxQueued: 1,
        },
      });
      await input.store.reserveRun(stage.runId);
      try {
        await input.store.upsert(canonical, {
          version: 2,
          provenance: "v2_native",
          runId: canonical.runId,
          generationId: canonical.generationId,
          childId: canonical.childId,
          chatId: canonical.chatId,
          workspaceId: canonical.workspaceId,
          task: canonical.taskPreview,
          reusableAuthority: false,
          authority: inertAuthority,
        });
      } catch (error) {
        input.store.releaseRunReservation(stage.runId);
        throw error;
      }
      return canonical;
    },

    /**
     * Advance a settled lane-worktree owner's persisted terminal V2 snapshot
     * from `worktreeSummary.disposition: "active"` to its finalized disposition
     * (`cleaned` / `retained_dirty` / `retained_commits` / `discarded`) once the
     * multi-stage lane completes, so Helper Chat and Remote (`agents:worktrees`)
     * show real diff stats and View diff / Discard actions.
     */
    async finalizeLaneWorktreeSummary(
      ownerRunId: string,
      worktreeSummary: SubagentWorktreeSummary,
    ): Promise<SubagentRunSnapshotV2 | undefined> {
      if (input.store.selection !== "v2") return undefined;
      await controlPersistenceTail;
      const previous = lastCanonicalSnapshots.get(ownerRunId);
      if (!previous) return undefined;
      const updated = parseSubagentRunSnapshotV2({
        ...previous,
        revision: previous.revision + 1,
        worktreeSummary,
      });
      if (!updated || !subagentRunSnapshotProgresses(previous, updated)) {
        return undefined;
      }
      worktreeSummaries.set(ownerRunId, worktreeSummary);
      await input.store.upsert(updated, manifestFor(updated));
      lastCanonicalSnapshots.set(ownerRunId, updated);
      return updated;
    },

    /**
     * Execute a `runs.host` command for a signed built-in or digest-approved project
     * workflow resource STRICTLY through `SubagentShellGateV2` + signed C17
     * `aiden-subagent-shell-runner` (no `cwd`/`env`/`shell` override, honoring Ask/Full/Deny).
     */
    async runWorkflowHostCommand(params: {
      readonly workflowId: string;
      readonly resourceName: string;
      readonly key: string;
      readonly command: string;
      readonly timeoutMs: number;
      readonly signal?: AbortSignal;
      /** Optional lane-owned managed Git worktree workspace when `isolation: "lane-worktree"` is active. */
      readonly externalLaneWorkspace?: {
        readonly workspace: Workspace;
        readonly summary?: SubagentWorktreeSummary;
      };
      readonly runShell?: typeof runSubagentShellProductionInert;
    }): Promise<{
      readonly exitCode: number;
      readonly stdout: string;
      readonly stderr: string;
      readonly timedOut: boolean;
    }> {
      if (input.store.selection !== "v2") {
        throw new Error("Workflow host commands require V2 subagent storage.");
      }
      const generationPermission = input.generationPermission ?? input.permission;
      const effectivePermission =
        generationPermission === "full"
          ? ("full" as const)
          : generationPermission === "ask"
            ? ("ask" as const)
            : ("none" as const);
      const effectiveWorkspace = params.externalLaneWorkspace?.workspace ?? input.workspace;
      const effectiveWorkspaceRoot = effectiveWorkspace.folderPath;
      if (
        input.shellEnabled !== true ||
        !input.shellBinary ||
        effectivePermission === "none" ||
        input.permission === "none" ||
        !effectiveWorkspaceRoot ||
        typeof input.requestApproval !== "function" ||
        typeof input.currentWorkspace !== "function" ||
        typeof input.validateWorkspace !== "function"
      ) {
        throw new Error("Workflow host shell execution is unavailable for this workspace.");
      }

      const allocateSafeHostId = (prefix: string): string => {
        for (let attempt = 0; attempt < 128; attempt += 1) {
          const candidate = `${prefix}-${allocateUuid()}`;
          if (isSafeSubagentIdentifier(candidate)) return candidate;
        }
        throw new Error(`Could not allocate a safe workflow host identifier (${prefix}).`);
      };
      const hostRunId = allocateSafeHostId("wfhost");
      const childId = allocateSafeHostId("child");
      const groupId = allocateSafeHostId("group");
      const at = now();
      const boundedTimeoutMs = Math.max(
        100,
        Math.min(Math.floor(params.timeoutMs), SUBAGENT_SHELL_TIMEOUT_MS),
      );
      const safeLabel =
        boundedUnicodePrefix(
          sanitizeSubagentSnapshotText(
            collapseSubagentTextToSingleLine(`${params.resourceName}:${params.key}`),
          ).trim(),
          120,
        ) || "Workflow host check";

      const identity: SubagentRunIdentity = {
        runId: hostRunId,
        groupId,
        childId,
      };
      const authority = prepareAuthority(
        identity,
        "fresh",
        createHash("sha256").update(`workflow-host:${params.workflowId}:${params.key}`).digest("hex"),
        boundedTimeoutMs + 60_000,
        1,
        {
          workspaceRead: true,
          workspaceWrite: false,
          shell: true,
          web: false,
          mcp: [],
          delegate: false,
        },
        undefined,
        undefined,
        params.externalLaneWorkspace
          ? subagentWorkspaceRevisionV2(effectiveWorkspace)
          : undefined,
      );

      const runningSnapshot = parseSubagentRunSnapshotV2({
        version: 2,
        runId: hostRunId,
        groupId,
        generationId: input.generationId,
        childId,
        chatId: input.chatId,
        workspaceId: input.workspace.id,
        revision: 1,
        role: "implementer",
        label: safeLabel,
        taskPreview: `Host command (${params.resourceName})`,
        state: "running",
        activity: `Running ${params.resourceName}:${params.key}`,
        startedAt: at,
        updatedAt: at,
        modelId: input.runtime.model.id,
        turns: 0,
        tools: 1,
        tokens: 0,
        milestones: ["verifying"],
        warnings: [],
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: authority.authorityRevision,
      });
      if (!runningSnapshot) {
        revokeAuthority(hostRunId);
        throw new Error("Could not construct workflow host command V2 snapshot.");
      }

      const manifest = manifestFor(runningSnapshot);

      await input.store.reserveRun(hostRunId);
      try {
        await input.store.upsert(runningSnapshot, manifest);
        lastCanonicalSnapshots.set(hostRunId, runningSnapshot);
      } catch (error) {
        input.store.releaseRunReservation(hostRunId);
        revokeAuthority(hostRunId);
        throw error;
      }

      const liveWorkspaceForHost = async (workspaceId: string): Promise<Workspace | undefined> => {
        const currentParent = await input.currentWorkspace!(workspaceId);
        if (!currentParent) return undefined;
        if (!params.externalLaneWorkspace) return currentParent;
        return {
          ...currentParent,
          folderPath: effectiveWorkspace.folderPath,
          ...(effectiveWorkspace.managedWorktree
            ? { managedWorktree: { ...effectiveWorkspace.managedWorktree } }
            : {}),
        };
      };
      const validateWorkspaceForHost = async (candidate: Workspace): Promise<void> => {
        if (params.externalLaneWorkspace?.workspace.managedWorktree && input.worktreeManager) {
          await input.worktreeManager.validateAllocatedWorktree(candidate);
          const currentParent = await input.currentWorkspace!(candidate.id);
          if (!currentParent) {
            throw new Error("Subagent parent workspace is no longer available.");
          }
          await input.validateWorkspace!(currentParent);
          return;
        }
        await input.validateWorkspace!(candidate);
      };

      const allocateSafeEffectUuid = (): string => {
        for (let attempt = 0; attempt < 128; attempt += 1) {
          const nonce = allocateUuid();
          if (
            isSafeSubagentIdentifier(`effect-${nonce}`) &&
            isSafeSubagentIdentifier(`approval-${nonce}`)
          ) {
            return nonce;
          }
        }
        throw new Error("Could not allocate a safe workflow host effect identifier.");
      };
      let capturedShellResult: SubagentShellResult | undefined;
      const underlyingRunner = params.runShell ?? runSubagentShellProductionInert;
      const broker = createSubagentShellBrokerV2({
        authority,
        childId,
        childLabel: safeLabel,
        workspace: effectiveWorkspace,
        parentPermission: effectivePermission,
        workspaceRoot: effectiveWorkspaceRoot,
        ledger: approvals,
        journal: input.store,
        currentAuthority: (runId) => (revokedRuns.has(runId) ? undefined : authorities.get(runId)),
        currentWorkspace: liveWorkspaceForHost,
        validateWorkspace: validateWorkspaceForHost,
        requestApproval: input.requestApproval,
        binary: input.shellBinary,
        runSignal: params.signal,
        implementerRunGrant: effectivePermission === "full",
        registry: input.workspaceOperationRegistry,
        now,
        randomUUID: allocateSafeEffectUuid,
        runShell: async (shellInput) => {
          const res = await underlyingRunner({
            ...shellInput,
            timeoutMs: Math.min(shellInput.timeoutMs, boundedTimeoutMs),
          });
          capturedShellResult = res;
          return res;
        },
      });

      const toolCallId = allocateSafeHostId("wfhost-call");
      let succeeded = false;
      try {
        const beforeResult = await broker.beforeToolCall(
          {
            toolCall: {
              type: "toolCall",
              id: toolCallId,
              name: SUBAGENT_RUN_COMMAND_TOOL_NAME,
              arguments: { command: params.command },
            },
            args: { command: params.command },
          } as unknown as Parameters<typeof broker.beforeToolCall>[0],
          params.signal,
        );
        if (beforeResult?.block) {
          throw new Error(beforeResult.reason || "Workflow host command was denied.");
        }
        await broker.execute({
          toolCallId,
          toolName: SUBAGENT_RUN_COMMAND_TOOL_NAME,
          arguments: { command: params.command },
          signal: params.signal,
        });
        if (!capturedShellResult) {
          throw new Error("Workflow host command produced no shell result.");
        }
        const timedOut = capturedShellResult.outcome === "timed_out";
        const exitCode =
          capturedShellResult.outcome === "exited" &&
          typeof capturedShellResult.exitCode === "number"
            ? capturedShellResult.exitCode
            : -1;
        succeeded = exitCode === 0 && !timedOut;
        return {
          exitCode,
          stdout: capturedShellResult.stdout,
          stderr: capturedShellResult.stderr,
          timedOut,
        };
      } finally {
        await broker.shutdown().catch(() => undefined);
        revokeAuthority(hostRunId);
        const doneAt = Math.max(now(), at);
        const terminalSnapshot = parseSubagentRunSnapshotV2({
          ...runningSnapshot,
          revision: 2,
          state: succeeded ? "completed" : "failed",
          updatedAt: doneAt,
          finishedAt: doneAt,
          ...(succeeded ? {} : { error: "Host command exited with non-zero status or failed." }),
        });
        if (terminalSnapshot) {
          await input.store.upsert(terminalSnapshot, manifest).catch(() => undefined);
          lastCanonicalSnapshots.set(hostRunId, terminalSnapshot);
        }
      }
    },
  };
}

export type ForegroundSubagentPersistenceV2 = ReturnType<
  typeof createForegroundSubagentPersistenceV2
>;
