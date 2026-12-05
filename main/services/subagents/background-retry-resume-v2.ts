// Electron-free production adapter for retrying or resuming terminal
// background subagent runs from Desktop IPC, `aiden serve`, or Aiden Remote.
// Always enforces `reusableAuthority: false` by re-validating live chat,
// workspace, permission, and model state and minting a fresh `runId` and
// `SubagentAuthorityV2`.

import { createHash, randomUUID } from "node:crypto";
import type { ThinkingLevel } from "@earendil-works/pi-agent-core";
import { isAcpHarnessProvider } from "../../../renderer/shared/acp-harness.js";
import { fenceAsData } from "../../../renderer/shared/agent-notices.js";
import { MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS } from "../../../renderer/shared/subagent-escalations.js";
import {
  isSafeSubagentIdentifier,
  isSubagentRunStateTerminal,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import { isGenerationThinkingLevel } from "../../../renderer/shared/generation-thinking.js";
import { sanitizeSubagentSnapshotText } from "../../../renderer/shared/subagent-safe-text.js";
import { persistedChatWorkspaceId } from "../chat-workspace-authority.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import { scheduledProviderFingerprint } from "../schedule-provider-binding.js";
import type { Workspace } from "../types.js";
import type { WorkspaceOperationRegistry } from "../workspace-operation-registry.js";
import { SubagentApprovalLedgerV2, SubagentRunGrantV2 } from "./approval-v2.js";
import {
  createSubagentAuthorityV2,
  resolveSubagentCapabilitiesV2,
  type SubagentCapabilitySetV2,
} from "./authority-v2.js";
import type { BackgroundSubagentRunV2 } from "./background-lifecycle-v2.js";
import type { BackgroundSubagentLaunchInputV2 } from "./background-subagent-runtime-core.js";
import { SUBAGENT_READ_TOOL_NAMES } from "./capability-profile.js";
import {
  MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
  MAX_SUBAGENT_TASK_CHARS,
  type SubagentTaskRequest,
} from "./contracts.js";
import { createFreshSubagentContext } from "./forked-context.js";
import {
  MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
  MAX_SUBAGENT_CHILD_TOOL_CALLS,
  MAX_SUBAGENT_CHILD_TURNS,
} from "./subagent-child-policy.js";
import type { SubagentRunStoreDispatcher } from "./subagent-run-store-dispatcher.js";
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
  subagentStructuredOutputEnabled,
} from "./feature-flag.js";
import { subagentOutputSchemaDigest } from "./subagent-structured-output.js";
import type { SubagentAcceptanceSpec } from "./subagent-acceptance-core.js";

const DEFAULT_BACKGROUND_DEADLINE_MS = 10 * 60_000;
const MAX_PRIOR_TRANSCRIPT_SEED_CHARS = 3_600;
const SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER = 4;
const MAX_SUBAGENT_CUMULATIVE_TOKENS = 10_000_000;

export interface BackgroundRetryChatRecord {
  readonly id: string;
  readonly workspaceId?: string;
  readonly botId?: string;
  readonly ephemeral?: boolean;
  readonly owner?: unknown;
  readonly providerId?: string;
  readonly model?: string;
  readonly thinkingLevel?: ThinkingLevel;
}

export interface BackgroundRetryResumeDependencies {
  readonly getChat: (chatId: string) => Promise<BackgroundRetryChatRecord | null>;
  readonly getWorkspace: (workspaceId: string) => Promise<Workspace | null | undefined>;
  readonly validateWorkspace: (workspace: Workspace) => Promise<void>;
  readonly resolveRuntime: (
    providerId: string,
    modelId: string,
    chatId: string,
  ) => Promise<ResolvedModelRuntime>;
  readonly readPriorTranscript?: (chatId: string, runId: string) => Promise<string | undefined>;
  readonly worktreeManager?: SubagentWorktreeManager;
  readonly launch: (input: BackgroundSubagentLaunchInputV2) => Promise<unknown>;
  readonly fileMutatorBinary?: string;
  readonly shellBinary?: string;
  readonly store?: SubagentRunStoreDispatcher;
  readonly workspaceOperationRegistry?: WorkspaceOperationRegistry;
  readonly writeEnabled?: () => boolean;
  readonly shellEnabled?: () => boolean;
  readonly worktreeEnabled?: () => boolean;
  readonly structuredOutputEnabled?: () => boolean;
  readonly acceptanceGatesEnabled?: () => boolean;
  readonly resolveOutputSchema?: (
    runId: string,
    scope: { readonly chatId: string; readonly workspaceId: string },
  ) => Readonly<Record<string, unknown>> | undefined;
  readonly resolveAcceptanceSpec?: (
    runId: string,
    scope: { readonly chatId: string; readonly workspaceId: string },
  ) => { readonly spec?: SubagentAcceptanceSpec; readonly policyDigest: string } | undefined;
  readonly resolveResponseModelVerification?: () =>
    | Promise<import("./subagent-child-runner.js").RunSubagentChildInput["responseModelVerification"]>
    | import("./subagent-child-runner.js").RunSubagentChildInput["responseModelVerification"];
  readonly resolveLspPrepassEnabled?: () => Promise<boolean> | boolean;
  readonly now?: () => number;
  readonly randomUUID?: () => string;
}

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

function clipText(text: string, maxChars: number): { text: string; truncated: boolean } {
  const chars = Array.from(text);
  if (chars.length <= maxChars) return { text, truncated: false };
  return { text: chars.slice(0, maxChars).join(""), truncated: true };
}

function safeTaskPreview(task: string): string {
  const cleaned = sanitizeSubagentSnapshotText(task)
    .replace(/[\r\n]+/gu, " ")
    .trim();
  return clipText(cleaned || "Background task", 240).text;
}

function allocateSafeId(prefix: string, allocateUuid: () => string): string {
  for (let attempt = 0; attempt < 128; attempt += 1) {
    const candidate = `${prefix}-${allocateUuid()}`;
    if (isSafeSubagentIdentifier(candidate)) return candidate;
  }
  throw new Error(`Could not allocate a safe subagent ${prefix} identifier.`);
}

function cumulativeTokenBudget(contextWindow: number | undefined): number {
  const perRequest =
    Number.isSafeInteger(contextWindow) && (contextWindow ?? 0) > 0
      ? contextWindow!
      : 1_000_000;
  return Math.min(
    MAX_SUBAGENT_CUMULATIVE_TOKENS,
    perRequest * SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER,
  );
}

export function createBackgroundRetryResumeAdapter(
  dependencies: BackgroundRetryResumeDependencies,
) {
  const now = dependencies.now ?? Date.now;
  const allocateUuid = dependencies.randomUUID ?? randomUUID;

  async function launchFresh(input: {
    readonly kind: "retry" | "resume";
    readonly scope: { readonly chatId: string; readonly workspaceId: string };
    readonly prior: BackgroundSubagentRunV2;
    readonly instruction?: string;
  }): Promise<{
    readonly sourceSnapshot: SubagentRunSnapshotV2;
    readonly snapshot: SubagentRunSnapshotV2;
  }> {
    const { prior, scope } = input;
    if (
      prior.snapshot.chatId !== scope.chatId ||
      prior.snapshot.workspaceId !== scope.workspaceId ||
      !isSubagentRunStateTerminal(prior.snapshot.state)
    ) {
      throw new Error("Only terminal background subagent runs in this chat can be re-run.");
    }

    const chat = await dependencies.getChat(scope.chatId);
    if (
      !chat ||
      chat.id !== scope.chatId ||
      persistedChatWorkspaceId(chat.workspaceId) !== scope.workspaceId
    ) {
      throw new Error("The chat for this background subagent is no longer available.");
    }
    if (chat.botId || chat.ephemeral || chat.owner) {
      throw new Error("Background subagent re-run is unavailable for this chat.");
    }

    const workspace = await dependencies.getWorkspace(scope.workspaceId);
    if (!workspace || !workspace.folderPath) {
      throw new Error("The workspace for this background subagent is no longer available.");
    }
    await dependencies.validateWorkspace(workspace);
    if (workspace.permission === "none") {
      throw new Error("Workspace access has been revoked for this chat.");
    }

    const providerId = chat.providerId;
    const modelId = chat.model ?? prior.snapshot.modelId;
    if (!providerId || !modelId) {
      throw new Error("No model is configured for this chat.");
    }
    const runtime = await dependencies.resolveRuntime(providerId, modelId, chat.id);
    if (isAcpHarnessProvider(runtime.provider.id)) {
      throw new Error("ACP harness providers cannot run background subagents.");
    }
    const thinkingLevel: ThinkingLevel = chat.thinkingLevel ?? "medium";

    const priorCaps = prior.manifest.authority.capabilities;
    const wantsWrite = priorCaps.workspaceWrite === true;
    const wantsShell = priorCaps.shell === true;
    // Fail closed: re-running a background writer from an idle chat or Remote
    // under Ask permission has no interactive upfront approval prompt.
    if ((wantsWrite || wantsShell) && workspace.permission !== "full") {
      throw new Error(
        "Re-running a writing background helper requires Full workspace permission or a new launch from chat.",
      );
    }
    if (priorCaps.web || priorCaps.mcp.length > 0) {
      throw new Error(
        "Re-running a background helper with web or MCP capabilities requires a new launch from chat.",
      );
    }

    const priorSchemaDigest = prior.manifest.outputSchemaDigest;
    let priorOutputSchema: Readonly<Record<string, unknown>> | undefined;
    if (priorSchemaDigest !== undefined) {
      if (!(dependencies.structuredOutputEnabled ?? subagentStructuredOutputEnabled)()) {
        throw new Error(
          "Cannot re-run a structured-output helper while structured output is disabled.",
        );
      }
      const resolvedSchema = dependencies.resolveOutputSchema?.(prior.snapshot.runId, scope);
      if (!resolvedSchema || subagentOutputSchemaDigest(resolvedSchema) !== priorSchemaDigest) {
        throw new Error(
          "Cannot retry or resume this helper because its original outputSchema is no longer available in memory (for example, after restart). Launch a new subagent with the schema instead.",
        );
      }
      priorOutputSchema = resolvedSchema;
    }

    const priorAcceptanceDigest = prior.manifest.acceptancePolicyDigest;
    let priorAcceptanceSpec: SubagentAcceptanceSpec | undefined;
    if (priorAcceptanceDigest !== undefined) {
      if (!(dependencies.acceptanceGatesEnabled ?? subagentAcceptanceGatesEnabled)()) {
        throw new Error(
          "Cannot re-run an acceptance-gated helper while acceptance gates are disabled.",
        );
      }
      const resolvedAcceptance = dependencies.resolveAcceptanceSpec?.(prior.snapshot.runId, scope);
      if (!resolvedAcceptance || resolvedAcceptance.policyDigest !== priorAcceptanceDigest) {
        throw new Error(
          "Cannot retry or resume this helper because its original acceptance gate specification is no longer available in memory (for example, after restart). Launch a new subagent with the gate instead.",
        );
      }
      priorAcceptanceSpec = resolvedAcceptance.spec;
    }

    if (prior.manifest.customAgentName !== undefined || prior.snapshot.agentName !== undefined) {
      throw new Error(
        "Cannot retry or resume a custom-agent helper through the legacy control adapter; re-launch with the approved custom agent instead.",
      );
    }

    const allowWrite = wantsWrite && (dependencies.writeEnabled?.() ?? true);
    const allowShell = wantsShell && (dependencies.shellEnabled?.() ?? false);
    if (wantsWrite && !allowWrite) {
      throw new Error("Workspace write capability is unavailable for background helpers.");
    }
    if (wantsShell && !allowShell) {
      throw new Error("Shell capability is unavailable for background helpers.");
    }
    // Fail closed BEFORE allocating any worktree if broker prerequisites are unavailable.
    if (allowShell && (!dependencies.shellBinary || dependencies.store?.selection !== "v2")) {
      throw new Error("Subagent shell approval broker is unavailable for background re-run.");
    }

    const requestedCaps: SubagentCapabilitySetV2 = {
      workspaceRead: true,
      workspaceWrite: allowWrite,
      shell: allowShell,
      web: false,
      delegation: false,
      mcp: [],
    };
    const granted = resolveSubagentCapabilitiesV2({
      requested: requestedCaps,
      root: requestedCaps,
      parent: requestedCaps,
      role: requestedCaps,
      userGrant: requestedCaps,
      rollout: {
        background: true,
        fork: false,
        workspaceWrite: allowWrite,
        shell: allowShell,
        web: false,
        mcp: false,
        delegation: false,
      },
      workspacePermission: workspace.permission,
      workspaceEgressApproval: allowWrite ? "per_call" : "unavailable",
    });
    if ((allowWrite && !granted.workspaceWrite) || (allowShell && !granted.shell)) {
      throw new Error(
        "Required write or shell capabilities could not be granted for background re-run.",
      );
    }

    const runId = allocateSafeId("run", allocateUuid);
    const childId = allocateSafeId("child", allocateUuid);
    const groupId = allocateSafeId(input.kind === "retry" ? "retry" : "resume", allocateUuid);
    const generationId = prior.snapshot.generationId;

    let allocated: SubagentWorktreeAllocationResult | undefined;
    const worktreeEnabled = dependencies.worktreeEnabled?.() ?? true;
    if ((granted.workspaceWrite || granted.shell) && dependencies.worktreeManager) {
      const isGitRepo = await dependencies.worktreeManager.isGitRepository(workspace.folderPath);
      const decision = decideSubagentWorktreeIsolation({
        execution: "background",
        role: prior.snapshot.role,
        capabilities: { workspaceWrite: granted.workspaceWrite, shell: granted.shell },
        batchConcurrentWriters: 1,
        isGitRepo,
        worktreeEnabled,
      });
      if (decision.mode === "isolated") {
        allocated = await dependencies.worktreeManager.allocateForRun({
          runId,
          chatId: scope.chatId,
          workspace,
        });
      }
    }

    try {
      const effectiveWorkspace = allocated?.effectiveWorkspace ?? workspace;
      const effectiveRoot = allocated?.worktreeRoot ?? workspace.folderPath;

      const issuedAt = now();
      const deadlineMs = DEFAULT_BACKGROUND_DEADLINE_MS;
      const freshContext = createFreshSubagentContext({
        chatId: scope.chatId,
        generationId,
      });
      const authority = createSubagentAuthorityV2({
        grantId: allocateSafeId("grant", allocateUuid),
        treeRootId: runId,
        runId,
        authorityRevision: 1,
        generationId,
        chatId: scope.chatId,
        workspaceId: scope.workspaceId,
        workspaceRevision: subagentWorkspaceRevisionV2(effectiveWorkspace),
        ownerDocumentId: "background-rerun",
        providerFingerprint: scheduledProviderFingerprint(runtime.provider),
        modelFingerprint: modelFingerprint(runtime),
        execution: "background",
        thinkingLevel,
        context: "fresh",
        contextRevision: freshContext.revisionHash,
        depth: 1,
        capabilities: granted,
        budgets: {
          maxDepth: 2,
          maxLaunches: MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
          maxActive: 4,
          maxQueued: 32,
          maxTokens: cumulativeTokenBudget(runtime.model.contextWindow),
          maxToolCalls: MAX_SUBAGENT_CHILD_TOOL_CALLS,
          maxTurns: MAX_SUBAGENT_CHILD_TURNS,
          maxOutputChars: MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
          maxNetworkOperations: 16,
          deadlineMs,
        },
        expiresAt: issuedAt + deadlineMs + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
      });

      const ledger = new SubagentApprovalLedgerV2(now);
      // Full-mode re-runs have no interactive approval dialog: if workspace
      // permission drops below "full" mid-run, run grants invalidate and
      // requestApproval fails closed.
      const failClosedRequestApproval = async (): Promise<boolean> => false;
      const writeRunGrant = granted.workspaceWrite
        ? new SubagentRunGrantV2(authority, "full", undefined, now)
        : undefined;
      const shellRunGrant = granted.shell
        ? new SubagentRunGrantV2(authority, "full", undefined, now)
        : undefined;

      const liveWorkspaceForRun = async (workspaceId: string): Promise<Workspace | undefined> => {
        const currentParent = await dependencies.getWorkspace(workspaceId);
        if (!currentParent) return undefined;
        if (!allocated) return currentParent;
        return {
          ...currentParent,
          folderPath: allocated.worktreeRoot,
          managedWorktree: { ...allocated.record.managedWorktree },
        };
      };

      const validateWorkspaceForRun = async (candidate: Workspace): Promise<void> => {
        if (allocated && dependencies.worktreeManager) {
          await dependencies.worktreeManager.validateAllocatedWorktree(candidate);
          const currentParent = await dependencies.getWorkspace(candidate.id);
          if (!currentParent) {
            throw new Error("Subagent parent workspace is no longer available.");
          }
          await dependencies.validateWorkspace(currentParent);
          return;
        }
        await dependencies.validateWorkspace(candidate);
      };

      let taskText = prior.manifest.task;
      if (input.kind === "resume") {
        const rawSeed =
          (await dependencies.readPriorTranscript
            ?.(scope.chatId, prior.snapshot.runId)
            .catch(() => undefined)) ??
          prior.terminalReport ??
          prior.snapshot.terminalMarkdown ??
          "";
        const sanitizedSeed = sanitizeSubagentSnapshotText(rawSeed).trim();
        const clippedSeed = clipText(sanitizedSeed, MAX_PRIOR_TRANSCRIPT_SEED_CHARS);
        const sanitizedInstruction = sanitizeSubagentSnapshotText(input.instruction ?? "").trim();
        const seedSection = clippedSeed.text
          ? `${fenceAsData(
              `Previous run transcript${clippedSeed.truncated ? " (truncated)" : ""}`,
              clippedSeed.text,
            )}\n\n`
          : "";
        taskText = clipText(
          `${seedSection}Continue from the previous helper run with this instruction:\n${sanitizedInstruction}`,
          MAX_SUBAGENT_TASK_CHARS,
        ).text;
      }

      const taskRequest: SubagentTaskRequest = {
        role: prior.snapshot.role,
        label: prior.snapshot.label,
        task: taskText,
        ...(priorOutputSchema ? { outputSchema: priorOutputSchema } : {}),
        ...(priorAcceptanceSpec ? { acceptance: priorAcceptanceSpec } : {}),
        capabilities: {
          workspaceRead: granted.workspaceRead,
          workspaceWrite: granted.workspaceWrite,
          shell: granted.shell,
          delegate: false,
          web: false,
          mcp: [],
        },
      };

      const snapshot: SubagentRunSnapshotV2 = {
        version: 2,
        runId,
        groupId,
        ...(input.kind === "retry" ? { retryOfRunId: prior.snapshot.runId } : {}),
        generationId,
        chatId: scope.chatId,
        workspaceId: scope.workspaceId,
        childId,
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: authority.authorityRevision,
        role: prior.snapshot.role,
        label: sanitizeSubagentSnapshotText(prior.snapshot.label).trim() || prior.snapshot.role,
        taskPreview: safeTaskPreview(taskText),
        state: "queued",
        activity:
          input.kind === "retry"
            ? "Queued to run again in the background."
            : "Queued to resume in the background.",
        revision: 1,
        startedAt: issuedAt,
        updatedAt: issuedAt,
        modelId: runtime.model.id,
        providerId: runtime.provider.id,
        ...(isGenerationThinkingLevel(thinkingLevel) ? { thinkingLevel } : {}),
        turns: 0,
        tools: 0,
        tokens: 0,
        warnings: [],
        ...(allocated ? { worktreeSummary: allocated.summary } : {}),
      };

      const responseModelVerification = dependencies.resolveResponseModelVerification
        ? await dependencies.resolveResponseModelVerification()
        : undefined;
      const lspPrepassEnabled = dependencies.resolveLspPrepassEnabled
        ? await dependencies.resolveLspPrepassEnabled()
        : undefined;

      await dependencies.launch({
        prepared: {
          authority,
          snapshot,
          task: taskText,
          groupId,
          ...(input.kind === "resume" ? { resumedFromRunId: prior.snapshot.runId } : {}),
          ...(priorSchemaDigest ? { outputSchemaDigest: priorSchemaDigest } : {}),
          ...(priorAcceptanceDigest ? { acceptancePolicyDigest: priorAcceptanceDigest } : {}),
        },
        execution: {
          runtime,
          thinkingLevel,
          ...(responseModelVerification ? { responseModelVerification } : {}),
          ...(lspPrepassEnabled !== undefined ? { lspPrepassEnabled } : {}),
          workspaceRoot: effectiveRoot,
          permission: workspace.permission,
          inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
          request: taskRequest,
          hasAllocatedWorktree: Boolean(allocated),
          ...(granted.workspaceWrite
            ? {
                prepareWorkspaceWriteApproval: (bindings, runSignal) =>
                  createSubagentWorkspaceWriteApprovalBrokerV2({
                    ledger,
                    authority,
                    currentAuthority: () => authority,
                    workspace: effectiveWorkspace,
                    parentPermission: workspace.permission,
                    currentWorkspace: liveWorkspaceForRun,
                    validateWorkspace: validateWorkspaceForRun,
                    workspaceRoot: effectiveRoot,
                    childId,
                    childLabel: snapshot.label,
                    bindings,
                    binary: dependencies.fileMutatorBinary,
                    requestApproval: failClosedRequestApproval,
                    registry: dependencies.workspaceOperationRegistry,
                    implementerRunGrant: prior.snapshot.role === "implementer",
                    preGrantedRunGrant: writeRunGrant,
                    runSignal,
                    now,
                  }),
              }
            : {}),
          ...(granted.shell && dependencies.shellBinary && dependencies.store?.selection === "v2"
            ? {
                prepareShellApproval: (bindings, runSignal) => {
                  if (bindings.length !== 1 || bindings[0]?.toolName !== "run_command") {
                    throw new Error("Subagent shell approval is unavailable.");
                  }
                  return createSubagentShellBrokerV2({
                    ledger,
                    authority,
                    currentAuthority: () => authority,
                    workspace: effectiveWorkspace,
                    parentPermission: workspace.permission,
                    currentWorkspace: liveWorkspaceForRun,
                    validateWorkspace: validateWorkspaceForRun,
                    workspaceRoot: effectiveRoot,
                    childId,
                    childLabel: snapshot.label,
                    journal: dependencies.store!,
                    binary: dependencies.shellBinary,
                    requestApproval: failClosedRequestApproval,
                    registry: dependencies.workspaceOperationRegistry,
                    implementerRunGrant: prior.snapshot.role === "implementer",
                    preGrantedRunGrant: shellRunGrant,
                    runSignal,
                    now,
                    randomUUID: allocateUuid,
                  });
                },
              }
            : {}),
          ...(dependencies.shellBinary && dependencies.store?.selection === "v2"
            ? {
                acceptanceHostShell: {
                  workspace: effectiveWorkspace,
                  parentPermission: workspace.permission,
                  ledger,
                  journal: dependencies.store,
                  currentAuthority: () => authority,
                  currentWorkspace: liveWorkspaceForRun,
                  validateWorkspace: validateWorkspaceForRun,
                  requestApproval: failClosedRequestApproval,
                  preGrantedShellRunGrant: shellRunGrant,
                  binary: dependencies.shellBinary,
                  registry: dependencies.workspaceOperationRegistry,
                  now,
                  randomUUID: allocateUuid,
                },
              }
            : {}),
        },
      });

      return {
        sourceSnapshot: prior.snapshot,
        snapshot,
      };
    } catch (error) {
      if (allocated && dependencies.worktreeManager) {
        await dependencies.worktreeManager.rollbackPreLaunch(runId).catch(() => undefined);
      }
      throw error;
    }
  }

  return {
    retry: (input: {
      readonly scope: { readonly chatId: string; readonly workspaceId: string };
      readonly prior: BackgroundSubagentRunV2;
    }) => launchFresh({ kind: "retry", ...input }),
    resume: (input: {
      readonly scope: { readonly chatId: string; readonly workspaceId: string };
      readonly prior: BackgroundSubagentRunV2;
      readonly instruction: string;
    }) => launchFresh({ kind: "resume", ...input }),
  };
}
