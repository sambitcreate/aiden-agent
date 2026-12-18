import { createHash, randomUUID } from "node:crypto";
import type { ThinkingLevel } from "@earendil-works/pi-agent-core";
import { isAcpHarnessProvider } from "../../../renderer/shared/acp-harness.js";
import {
  isSafeSubagentIdentifier,
  mergeMonotonicSubagentRunUsage,
  parseSubagentRunSnapshotV2,
  parseSubagentRunUsageSummaryV2,
  subagentRunUsageTotalTokens,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotText,
} from "../../../renderer/shared/subagent-safe-text.js";
import { persistedChatWorkspaceId } from "../chat-workspace-authority.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import { scheduledProviderFingerprint } from "../schedule-provider-binding.js";
import type { ToolApprovalPrompt } from "../tool-approval.js";
import type { Workspace } from "../types.js";
import { SubagentApprovalLedgerV2 } from "./approval-v2.js";
import {
  createSubagentAuthorityV2,
  resolveSubagentCapabilitiesV2,
  type SubagentCapabilitySetV2,
} from "./authority-v2.js";
import { SUBAGENT_READ_TOOL_NAMES } from "./capability-profile.js";
import type { SubagentRuntimeChild } from "./child-agent-runtime.js";
import { MAX_QUEUED_SUBAGENT_CHILDREN } from "./concurrency-gate.js";
import {
  MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
  MAX_SUBAGENT_SUMMARY_CHARS,
  type SubagentTaskResult,
} from "./contracts.js";
import {
  capturePersistedSubagentContext,
  cloneSubagentContextMessages,
  createFreshSubagentContext,
} from "./forked-context.js";
import {
  capturePrunedSubagentContext,
  deleteForkOverflowRun,
  writePrunedForkOverflowSidecar,
  type PrunedSubagentContextCapture,
} from "./forked-context-pruned.js";
import { subagentForkModeV2Enabled } from "./feature-flag.js";
import {
  DEFAULT_SUBAGENT_CHILD_DEADLINE_MS,
  MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
  MAX_SUBAGENT_CHILD_TOOL_CALLS,
  MAX_SUBAGENT_CHILD_TURNS,
} from "./subagent-child-policy.js";
import type { RunSubagentChildInput } from "./subagent-child-runner.js";
import type {
  SubagentControlMainV2,
  SubagentRetryPreparationAdapterV2,
  SubagentRetryPreparationMainV2,
} from "./subagent-control-main.js";
import { cumulativeSubagentTokenBudget } from "./subagent-foreground-persistence-v2.js";
import type { NativeSubagentPrivateRunManifestV2 } from "./subagent-run-store-v2-core.js";
import { transcriptStatus, type SubagentTranscriptFactory } from "./subagent-supervisor-core.js";
import {
  createSubagentWorkspaceWriteApprovalBrokerV2,
  subagentWorkspaceRevisionV2,
} from "./subagent-workspace-write.js";

const READ_ONLY_CAPABILITIES: SubagentCapabilitySetV2 = {
  workspaceRead: true,
  workspaceWrite: false,
  shell: false,
  web: false,
  delegation: false,
  mcp: [],
};

export interface SubagentRetryChatRecord {
  id: string;
  workspaceId?: string;
  botId?: string;
  providerId?: string;
  model?: string;
  thinkingLevel?: ThinkingLevel;
  messages?: unknown[];
}

export interface SubagentRetryPreparationDependenciesV2 {
  store: {
    selection: "v1" | "v2";
    reserveRun(runId: string): Promise<void>;
    releaseRunReservation(runId: string): void;
    upsert(
      snapshot: SubagentRunSnapshotV2,
      manifest: NativeSubagentPrivateRunManifestV2,
    ): Promise<unknown>;
    getAcceptanceRecord?(runId: string): Promise<unknown>;
  };
  control: Pick<SubagentControlMainV2, "update">;
  getChat(chatId: string): Promise<SubagentRetryChatRecord | null>;
  getWorkspace(workspaceId: string): Promise<Workspace | null | undefined>;
  validateWorkspace(workspace: Workspace): Promise<void>;
  resolveRuntime(
    providerId: string,
    modelId: string,
    chatId: string,
  ): Promise<ResolvedModelRuntime>;
  runChild(input: RunSubagentChildInput): Promise<SubagentTaskResult>;
  resolveResponseModelVerification?: () =>
    | Promise<RunSubagentChildInput["responseModelVerification"]>
    | RunSubagentChildInput["responseModelVerification"];
  resolveLspPrepassEnabled?: () => Promise<boolean> | boolean;
  writeEnabled?: () => boolean;
  fileMutatorBinary?: string;
  requestApproval?: (
    descriptor: Omit<ToolApprovalPrompt, "approvalId">,
    signal: AbortSignal | undefined,
    ownerDocumentId: string,
  ) => Promise<boolean>;
  createTranscript?: SubagentTranscriptFactory;
  onSnapshot?: (snapshot: SubagentRunSnapshotV2) => void;
  /** Absolute profile root for persisting `0o600` pruned-fork overflow sidecars on forked retries. */
  forkOverflowProfileRoot?: string;
  now?: () => number;
  randomUUID?: () => string;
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

function allocateSafeId(prefix: string, allocateUuid: () => string): string {
  for (let attempt = 0; attempt < 128; attempt += 1) {
    const candidate = `${prefix}-${allocateUuid()}`;
    if (isSafeSubagentIdentifier(candidate)) return candidate;
  }
  throw new Error(`Could not allocate a safe subagent ${prefix} identity.`);
}

/**
 * Production retry preparation adapter.
 *
 * Enforces `reusableAuthority: false`: every retry re-reads live chat,
 * workspace, permission, and model state, mints a fresh `SubagentAuthorityV2`
 * with a fresh `grantId`, fresh `expiresAt > now()`, and an empty
 * `SubagentApprovalLedgerV2` (never replaying persisted grants or authority).
 */
const MAX_RETRY_ACTIVITY_CHARS = 160;
const MAX_RETRY_WARNING_CHARS = 240;
const MAX_RETRY_TERMINAL_MARKDOWN_CHARS = 12_000;

function stripControlChars(value: string, allowNewlines: boolean): string {
  let out = "";
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (allowNewlines && (code === 10 || code === 13)) {
      out += value[index];
    } else if (code <= 31 || (code >= 127 && code <= 159) || code === 0x2028 || code === 0x2029) {
      out += " ";
    } else {
      out += value[index];
    }
  }
  return out;
}

function projectRetrySingleLine(value: string, maxChars: number): string | undefined {
  const marker = "...";
  let safe = sanitizeSubagentSnapshotText(
    collapseSubagentTextToSingleLine(stripControlChars(value, false)),
  ).trim();
  for (let attempt = 0; attempt < 8 && safe.length > maxChars; attempt += 1) {
    let end = Math.max(0, maxChars - marker.length);
    if (end > 0 && /[\uD800-\uDBFF]/u.test(safe[end - 1]!)) end -= 1;
    safe = sanitizeSubagentSnapshotText(`${safe.slice(0, end)}${marker}`).trim();
  }
  if (!safe || safe.length > maxChars || sanitizeSubagentSnapshotText(safe) !== safe) {
    return undefined;
  }
  return safe;
}

function projectRetryMarkdown(value: string): string | undefined {
  const marker = "\n\n... [report truncated]";
  let safe = sanitizeSubagentSnapshotText(stripControlChars(value, true)).trim();
  for (
    let attempt = 0;
    attempt < 8 && safe.length > MAX_RETRY_TERMINAL_MARKDOWN_CHARS;
    attempt += 1
  ) {
    let end = Math.max(0, MAX_RETRY_TERMINAL_MARKDOWN_CHARS - marker.length);
    if (end > 0 && /[\uD800-\uDBFF]/u.test(safe[end - 1]!)) end -= 1;
    safe = sanitizeSubagentSnapshotText(`${safe.slice(0, end)}${marker}`).trim();
  }
  if (
    !safe ||
    safe.length > MAX_RETRY_TERMINAL_MARKDOWN_CHARS ||
    sanitizeSubagentSnapshotText(safe) !== safe
  ) {
    return undefined;
  }
  return safe;
}

function fallbackTerminalActivity(state: SubagentRunSnapshotV2["state"]): string {
  switch (state) {
    case "completed":
      return "Retry completed.";
    case "timed_out":
      return "Retry timed out.";
    case "stopped":
      return "Stopped by owner.";
    case "interrupted":
      return "Retry interrupted.";
    default:
      return "Retry failed.";
  }
}

export function createSubagentRetryPreparationAdapterV2(
  deps: SubagentRetryPreparationDependenciesV2,
): SubagentRetryPreparationAdapterV2 {
  const now = deps.now ?? Date.now;
  const allocateUuid = deps.randomUUID ?? randomUUID;

  return async (request): Promise<SubagentRetryPreparationMainV2> => {
    if (deps.store.selection !== "v2") {
      throw new Error("Subagent retry requires V2 persistence.");
    }
    const { source } = request;
    if (source.execution !== "foreground" || source.depth !== 1) {
      throw new Error("Subagent retry is only available for depth-1 foreground runs.");
    }
    if (
      source.acceptanceStatus !== undefined ||
      (await deps.store.getAcceptanceRecord?.(source.runId)) != null
    ) {
      throw new Error(
        "Cannot retry this helper because its original acceptance gate specification is no longer available. Launch a new subagent with the gate instead.",
      );
    }
    if (source.agentName !== undefined) {
      throw new Error(
        "Cannot retry a custom-agent helper through the legacy foreground retry adapter; re-launch with the approved custom agent instead.",
      );
    }

    const chat = await deps.getChat(source.chatId);
    if (
      !chat ||
      chat.id !== source.chatId ||
      chat.botId ||
      persistedChatWorkspaceId(chat.workspaceId) !== source.workspaceId
    ) {
      throw new Error("Subagent retry chat is unavailable or changed workspace.");
    }

    const workspace = await deps.getWorkspace(source.workspaceId);
    if (!workspace || !workspace.folderPath || workspace.permission === "none") {
      throw new Error("Subagent retry workspace access was revoked.");
    }
    await deps.validateWorkspace(workspace);

    const isImplementer = source.role === "implementer";
    const writeEnabled = deps.writeEnabled ? deps.writeEnabled() : false;
    const writeAvailable =
      isImplementer &&
      writeEnabled &&
      (workspace.permission === "ask" || workspace.permission === "full") &&
      typeof deps.requestApproval === "function";
    if (isImplementer && !writeAvailable) {
      throw new Error(
        "Subagent implementer retry requires live workspace write permission and approvals.",
      );
    }

    const providerId = source.providerId ?? chat.providerId;
    const modelId = source.modelId || chat.model;
    if (!providerId || !modelId) {
      throw new Error("Subagent retry model binding is unavailable.");
    }
    if (isAcpHarnessProvider(providerId)) {
      throw new Error("Subagent retry is unavailable for ACP harness providers.");
    }
    const runtime = await deps.resolveRuntime(providerId, modelId, chat.id);
    if (isAcpHarnessProvider(runtime.provider.id)) {
      throw new Error("Subagent retry is unavailable for ACP harness providers.");
    }
    const thinkingLevel: ThinkingLevel =
      (source.thinkingLevel as ThinkingLevel | undefined) ?? chat.thinkingLevel ?? "off";

    // Retries never reuse a stale cached parent prefix (reusableAuthority: false);
    // capture fresh bounded persisted context (64 KiB pruned when V2 fork mode is on).
    let prunedForkCapture: PrunedSubagentContextCapture | undefined;
    const contextCapture =
      source.context === "fork"
        ? subagentForkModeV2Enabled()
          ? (prunedForkCapture = capturePrunedSubagentContext(chat))
          : capturePersistedSubagentContext(chat)
        : createFreshSubagentContext({
            chatId: chat.id,
            generationId: source.generationId,
          });
    if (contextCapture.chatId !== chat.id) {
      throw new Error("Subagent retry context does not belong to this chat.");
    }

    const issuedAt = now();
    if (!Number.isFinite(issuedAt) || issuedAt < 0) {
      throw new Error("Invalid subagent retry clock.");
    }
    const deadlineMs = DEFAULT_SUBAGENT_CHILD_DEADLINE_MS;
    const requestedCapabilities: SubagentCapabilitySetV2 = {
      ...READ_ONLY_CAPABILITIES,
      workspaceWrite: writeAvailable,
    };
    const capabilities = resolveSubagentCapabilitiesV2({
      requested: requestedCapabilities,
      root: requestedCapabilities,
      parent: requestedCapabilities,
      role: requestedCapabilities,
      rollout: {
        background: false,
        fork: source.context === "fork",
        workspaceWrite: writeAvailable,
        shell: false,
        web: false,
        mcp: false,
        delegation: false,
      },
      userGrant: requestedCapabilities,
      workspacePermission: workspace.permission,
      workspaceEgressApproval: writeAvailable ? "per_call" : "unavailable",
    });

    const authority = createSubagentAuthorityV2({
      grantId: allocateSafeId("grant", allocateUuid),
      treeRootId: allocateSafeId("tree", allocateUuid),
      runId: request.runId,
      depth: 1,
      authorityRevision: 1,
      generationId: source.generationId,
      chatId: chat.id,
      workspaceId: workspace.id,
      workspaceRevision: subagentWorkspaceRevisionV2(workspace),
      ownerDocumentId: request.owner.ownerDocumentId,
      providerFingerprint: scheduledProviderFingerprint(runtime.provider),
      modelFingerprint: modelFingerprint(runtime),
      contextRevision: contextCapture.revisionHash,
      execution: "foreground",
      context: source.context,
      thinkingLevel,
      capabilities,
      budgets: {
        deadlineMs,
        maxTurns: MAX_SUBAGENT_CHILD_TURNS,
        maxToolCalls: MAX_SUBAGENT_CHILD_TOOL_CALLS,
        maxOutputChars: Math.max(MAX_SUBAGENT_SUMMARY_CHARS, MAX_SUBAGENT_CHILD_OUTPUT_CHARS),
        maxTokens: cumulativeSubagentTokenBudget(runtime.model.contextWindow),
        maxLaunches: MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
        maxDepth: 1,
        maxActive: runtime.provider.deployment === "local" ? 1 : 2,
        maxQueued: MAX_QUEUED_SUBAGENT_CHILDREN,
        maxNetworkOperations: 1,
      },
      expiresAt: issuedAt + deadlineMs,
    });

    const queuedSnapshot = parseSubagentRunSnapshotV2({
      version: 2,
      runId: request.runId,
      groupId: request.groupId,
      generationId: source.generationId,
      childId: request.childId,
      chatId: chat.id,
      workspaceId: workspace.id,
      revision: 1,
      role: source.role,
      label: source.label,
      taskPreview: source.taskPreview,
      state: "queued",
      activity: "Queued",
      startedAt: issuedAt,
      updatedAt: issuedAt,
      modelId: runtime.model.id,
      ...(source.providerId ? { providerId: source.providerId } : {}),
      ...(source.thinkingLevel ? { thinkingLevel: source.thinkingLevel } : {}),
      ...(source.modelSelection ? { modelSelection: source.modelSelection } : {}),
      turns: 0,
      tools: 0,
      tokens: 0,
      warnings: [],
      depth: 1,
      execution: "foreground",
      context: source.context,
      authorityRevision: authority.authorityRevision,
      retryOfRunId: request.retryOfRunId,
    });
    if (!queuedSnapshot) {
      throw new Error("Could not construct a valid subagent retry snapshot.");
    }

    const manifest: NativeSubagentPrivateRunManifestV2 = {
      version: 2,
      provenance: "v2_native",
      runId: queuedSnapshot.runId,
      generationId: queuedSnapshot.generationId,
      childId: queuedSnapshot.childId,
      chatId: queuedSnapshot.chatId,
      workspaceId: queuedSnapshot.workspaceId,
      task: queuedSnapshot.taskPreview,
      reusableAuthority: false,
      authority,
    };

    const freshApprovals = new SubagentApprovalLedgerV2(now);
    const stopController = new AbortController();
    let authorityRevoked = false;
    let liveChild: SubagentRuntimeChild | undefined;
    let latestSnapshot = queuedSnapshot;
    let started = false;
    let reserved = false;
    let initialPersisted = false;
    let initialPersistFailed = false;
    let persistenceTail: Promise<void> = Promise.resolve();
    let persistenceError: unknown;

    const ensureInitialPersisted = async (): Promise<void> => {
      if (initialPersisted) return;
      if (initialPersistFailed) {
        throw persistenceError ?? new Error("Initial subagent retry persistence failed.");
      }
      let overflowWritten = false;
      try {
        await deps.store.reserveRun(request.runId);
        reserved = true;
        if (
          prunedForkCapture &&
          prunedForkCapture.spilledEntries.length > 0 &&
          deps.forkOverflowProfileRoot
        ) {
          await writePrunedForkOverflowSidecar({
            profileRoot: deps.forkOverflowProfileRoot,
            chatId: chat.id,
            runId: request.runId,
            entries: prunedForkCapture.spilledEntries,
            now,
          });
          overflowWritten = true;
        }
        await deps.store.upsert(queuedSnapshot, manifest);
        initialPersisted = true;
        deps.onSnapshot?.(structuredClone(queuedSnapshot));
      } catch (error) {
        initialPersistFailed = true;
        if (overflowWritten && deps.forkOverflowProfileRoot) {
          await deleteForkOverflowRun(deps.forkOverflowProfileRoot, request.runId).catch(
            () => undefined,
          );
        }
        if (reserved) {
          reserved = false;
          deps.store.releaseRunReservation(request.runId);
        }
        throw error;
      }
    };

    const persist = (next: SubagentRunSnapshotV2): void => {
      latestSnapshot = next;
      if (!started || initialPersistFailed) return;
      const write = async () => {
        if (initialPersistFailed) return;
        if (!initialPersisted) await ensureInitialPersisted();
        await deps.store.upsert(next, manifest);
        deps.onSnapshot?.(structuredClone(next));
      };
      persistenceTail = persistenceTail.then(write, write).catch((error: unknown) => {
        persistenceError ??= error;
      });
    };

    const advance = (
      patch: Partial<SubagentRunSnapshotV2> & { state: SubagentRunSnapshotV2["state"] },
    ): void => {
      if (authorityRevoked && patch.state !== "stopped") return;
      const at = Math.max(latestSnapshot.updatedAt, now());
      const terminal =
        patch.state === "completed" ||
        patch.state === "failed" ||
        patch.state === "timed_out" ||
        patch.state === "interrupted" ||
        patch.state === "stopped";
      const {
        activity: rawActivity,
        terminalMarkdown: rawMarkdown,
        warnings: rawWarnings,
        ...restPatch
      } = patch;
      const safeActivity =
        typeof rawActivity === "string"
          ? projectRetrySingleLine(rawActivity, MAX_RETRY_ACTIVITY_CHARS)
          : rawActivity;
      const safeMarkdown =
        typeof rawMarkdown === "string" ? projectRetryMarkdown(rawMarkdown) : undefined;
      const safeWarnings =
        rawWarnings !== undefined
          ? rawWarnings
              .map((entry) => projectRetrySingleLine(entry, MAX_RETRY_WARNING_CHARS))
              .filter((entry): entry is string => Boolean(entry))
          : latestSnapshot.warnings;
      const candidate =
        parseSubagentRunSnapshotV2({
          ...latestSnapshot,
          ...restPatch,
          ...(rawActivity !== undefined ? { activity: safeActivity } : {}),
          ...(safeMarkdown !== undefined ? { terminalMarkdown: safeMarkdown } : {}),
          warnings: safeWarnings,
          revision: latestSnapshot.revision + 1,
          updatedAt: at,
          ...(terminal ? { finishedAt: at } : {}),
        }) ??
        (terminal
          ? parseSubagentRunSnapshotV2({
              ...latestSnapshot,
              state: patch.state,
              activity: fallbackTerminalActivity(patch.state),
              warnings: [],
              revision: latestSnapshot.revision + 1,
              updatedAt: at,
              finishedAt: at,
            })
          : undefined);
      if (!candidate) return;
      try {
        const updated = deps.control.update(request.runId, candidate);
        persist(updated);
      } catch {
        // Control may already have stopped the run concurrently.
      }
    };

    return {
      registration: {
        snapshot: queuedSnapshot,
        ownerDocumentId: request.owner.ownerDocumentId,
        revokeApprovals: () => {
          authorityRevoked = true;
          freshApprovals.cancelRun(request.runId);
        },
        stop: (reason) => {
          authorityRevoked = true;
          freshApprovals.cancelRun(request.runId);
          if (!stopController.signal.aborted) stopController.abort(reason);
          liveChild?.cancel(reason);
        },
        steer: (instruction) => {
          if (authorityRevoked || !liveChild?.steer) {
            throw new Error("Subagent retry child is not active for steering.");
          }
          liveChild.steer(instruction);
        },
        currentSnapshot: () => latestSnapshot,
        settle: async () => {
          await persistenceTail;
          if (persistenceError) throw persistenceError;
        },
        onSnapshot: (controlSnapshot) => {
          if (controlSnapshot.state === "stopped") {
            persist(controlSnapshot);
          }
        },
      },
      start: (controlSignal: AbortSignal) => {
        started = true;
        const runSignal = AbortSignal.any([controlSignal, stopController.signal]);
        let recorder;
        try {
          recorder = deps.createTranscript?.({
            runId: request.runId,
            chatId: chat.id,
            task: source.taskPreview,
          });
        } catch {
          recorder = undefined;
        }
        const currentAuthority = () => (authorityRevoked ? undefined : authority);
        const initialWrite = ensureInitialPersisted().catch((error: unknown) => {
          persistenceError ??= error;
          throw error;
        });
        persistenceTail = persistenceTail
          .then(
            () => initialWrite,
            () => initialWrite,
          )
          .catch(() => undefined);
        void (async () => {
          try {
            await initialWrite;
            if (runSignal.aborted || authorityRevoked) return;
            const responseModelVerification = deps.resolveResponseModelVerification
              ? await deps.resolveResponseModelVerification()
              : undefined;
            const lspPrepassEnabled = deps.resolveLspPrepassEnabled
              ? await deps.resolveLspPrepassEnabled()
              : undefined;
            const result = await deps.runChild({
              authority: {
                generationId: source.generationId,
                chatId: chat.id,
                workspaceId: workspace.id,
              },
              execution: "foreground",
              runId: request.runId,
              childId: request.childId,
              groupId: request.groupId,
              runtime,
              thinkingLevel,
              ...(responseModelVerification ? { responseModelVerification } : {}),
              ...(lspPrepassEnabled !== undefined ? { lspPrepassEnabled } : {}),
              workspaceRoot: workspace.folderPath!,
              permission: workspace.permission,
              inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
              v2Authority: authority,
              currentV2Authority: currentAuthority,
              ...(writeAvailable && deps.requestApproval
                ? {
                    prepareWorkspaceWriteApproval: (bindings, signal) =>
                      createSubagentWorkspaceWriteApprovalBrokerV2({
                        authority,
                        childId: request.childId,
                        childLabel: source.label,
                        workspace,
                        parentPermission: workspace.permission,
                        workspaceRoot: workspace.folderPath!,
                        bindings,
                        binary: deps.fileMutatorBinary,
                        ledger: freshApprovals,
                        currentAuthority: (runId) =>
                          runId === request.runId ? currentAuthority() : undefined,
                        currentWorkspace: async (id) => (await deps.getWorkspace(id)) ?? undefined,
                        validateWorkspace: deps.validateWorkspace,
                        requestApproval: deps.requestApproval!,
                        runSignal: signal,
                        implementerRunGrant: isImplementer,
                        now,
                      }),
                  }
                : {}),
              context: {
                mode: contextCapture.mode,
                revisionHash: contextCapture.revisionHash,
                messages: cloneSubagentContextMessages(contextCapture, runtime),
              },
              request: {
                role: source.role,
                label: source.label,
                task: source.taskPreview,
              },
              signal: runSignal,
              transcript: recorder,
              onChildCreated: (child) => {
                liveChild = child;
                if (runSignal.aborted) child.cancel(new Error("Subagent retry stopped."));
              },
              telemetry: {
                starting: () => advance({ state: "starting", activity: "Starting retry" }),
                running: () => advance({ state: "running", activity: "Running retry" }),
                turnStarted: () => {},
                toolStarted: () => {},
                textDelta: () => {},
                textReconciled: () => {},
                usage: () => {},
              },
            });
            if (recorder) {
              await recorder.finish(transcriptStatus(result.status)).catch(() => undefined);
            }
            if (!authorityRevoked) {
              const parsedUsage =
                result.usage !== undefined
                  ? parseSubagentRunUsageSummaryV2(result.usage)
                  : undefined;
              const mergedUsage = parsedUsage
                ? mergeMonotonicSubagentRunUsage(latestSnapshot.usage, parsedUsage)
                : undefined;
              advance({
                state: result.status,
                activity: undefined,
                ...(result.summary ? { terminalMarkdown: result.summary } : {}),
                ...(result.warning ? { warnings: [result.warning] } : {}),
                ...(mergedUsage
                  ? {
                      usage: mergedUsage,
                      turns: Math.max(latestSnapshot.turns, mergedUsage.turns),
                      tokens: Math.max(
                        latestSnapshot.tokens,
                        subagentRunUsageTotalTokens(mergedUsage),
                      ),
                    }
                  : {}),
              });
            }
          } catch {
            if (recorder) {
              await recorder
                .finish(runSignal.aborted ? "cancelled" : "failed")
                .catch(() => undefined);
            }
            if (!authorityRevoked) {
              advance({
                state: runSignal.aborted ? "interrupted" : "failed",
                activity: undefined,
                warnings: ["This helper couldn't finish."],
              });
            }
          } finally {
            authorityRevoked = true;
            freshApprovals.cancelRun(request.runId);
            liveChild = undefined;
          }
        })();
      },
    };
  };
}
