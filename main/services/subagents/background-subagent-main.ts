import { BrowserWindow, Notification } from "electron";
import { agentNotice } from "../../../renderer/shared/agent-notices.js";
import { isSubagentRunStateTerminal } from "../../../renderer/shared/subagent-runs.js";
import { app, ipcMain, logger } from "../../platform.js";
import { requestAppPath } from "../app-navigation.js";
import { chatActivityRegistry } from "../chat-activity.js";
import { chatProgressEvents } from "../chat-progress-events.js";
import { chatStore } from "../chat-store.js";
import { persistedChatWorkspaceId } from "../chat-workspace-authority.js";
import { configStore } from "../config-store.js";
import { ensureUserDataDir } from "../data-store.js";
import { gitInvalidateWorktreeDisplayCache } from "../git.js";
import { assertManagedWorktreeAdmission } from "../managed-worktree-admission.js";
import { resolveModelRuntime } from "../model-runtime.js";
import { createBackgroundRetryResumeAdapter } from "./background-retry-resume-v2.js";
import {
  createBackgroundSubagentReadinessGate,
  createBackgroundSubagentRuntimeV2,
} from "./background-subagent-runtime-core.js";
import { BackgroundSubagentNotices } from "./background-subagent-notices.js";
import { subagentRuntimeRegistry } from "./child-agent-runtime.js";
import {
  subagentAcceptanceGatesEnabled,
  subagentChildShellEnabled,
  subagentChildWebEnabled,
  subagentChildWriteEnabled,
  subagentResponseModelVerifyEnabled,
  subagentStructuredOutputEnabled,
  subagentWorkflowResumeEnabled,
  subagentWorktreeEnabled,
} from "./feature-flag.js";
import {
  createWorkflowProcessRegistry,
  createWorkflowResumeTurnDelivery,
  createWorkflowWorktreeInspector,
  prepareWorkflowResumeV2,
  readGitHeadSha,
  runStartupWorkflowAutoResume,
  type PreparedWorkflowResumeV2,
  WorkflowResumeHandoffs,
} from "./workflow-resume-service.js";
import {
  workflowHasUncompletedMutatingSteps,
  type WorkflowRunRecordV2,
  type WorkflowStepCapabilitiesV2,
} from "./workflow-reuse-core.js";
import { parseSubagentModelSettings } from "./subagent-model-selection.js";
import { resolveEffectiveSubagentWatchdogConfig } from "./watchdog/subagent-watchdog-core.js";
import { cloneSubagentContextMessages, createFreshSubagentContext } from "./forked-context.js";
import { runProductionSubagentChild } from "./subagent-child-runtime.js";
import { peekLoadedSubsystem, registerLoadedSubsystem } from "../../loaded-subsystems.js";
import { createSubagentKeepAwakeTransitionFilter } from "../keep-awake/keep-awake-inputs.js";
import { subagentControlMainV2 } from "./subagent-control-main.js";
import { resolveSubagentFileMutatorBinary } from "./subagent-file-mutator-io.js";
import { resolveSubagentShellRunnerBinary } from "./subagent-shell-runner-io.js";
import { createSubagentNotificationService } from "./subagent-notifications.js";
import { SubagentEscalationRegistryV2 } from "./subagent-escalation-v2.js";
import { createSubagentRetryPreparationAdapterV2 } from "./subagent-retry-v2.js";
import { subagentRunStore, subagentTranscriptStore } from "./subagent-run-store.js";
import { createSubagentTranscriptFactory } from "./subagent-transcript-store.js";
import { createSubagentWorktreeManager } from "./subagent-worktree-manager.js";
import { workspaceOperationRegistry } from "../workspace-operation-registry.js";

export const subagentWorktreeManagerMain = createSubagentWorktreeManager({
  resolveWorktreeRoot: () => ensureUserDataDir("subagent-worktrees"),
  resolveRegistryDirectory: () => ensureUserDataDir("subagent-worktrees-meta"),
  runWorktreeSetupHooks: async (event) => {
    const { runWorktreeSetupHooksWithResult } = await import("../agent-surface-hooks.js");
    const { notices, ranHooks } = await runWorktreeSetupHooksWithResult({
      sourceFolderPath: event.sourceFolderPath,
      sourceRoot: event.sourceRoot,
      worktreePath: event.worktreePath,
      workspacePath: event.workspacePath,
      workspaceId: event.workspace.id,
      branch: event.branch,
    });
    if (ranHooks.length > 0) {
      await gitInvalidateWorktreeDisplayCache(event.worktreePath);
    }
    for (const notice of notices) logger.warn("hooks", notice);
  },
});

export const subagentNotificationsMain = createSubagentNotificationService({
  isSupported: () => Notification.isSupported(),
  isAppFocused: () => BrowserWindow.getFocusedWindow() !== null,
  chatExists: async (chatId) => Boolean(await chatStore.getMeta(chatId)),
  create: (options) => new Notification(options),
  openPath: async (targetPath) => {
    await requestAppPath(targetPath);
  },
  onError: (stage) => {
    logger.warn("subagents", `Background subagent notification ${stage} failed.`);
  },
});

export const subagentEscalationRegistryMain = new SubagentEscalationRegistryV2({
  onPendingOpened: (view) => {
    chatActivityRegistry.requestBackgroundAttention(
      view.escalationId,
      view.runId,
      view.chatId,
      "input",
    );
    ipcMain.broadcast("chat:subagent-escalations", {
      chatId: view.chatId,
      escalations: subagentEscalationRegistryMain.listPendingForChatId(view.chatId),
    });
    chatProgressEvents.changed(view.chatId);
  },
  onPendingSettled: (view) => {
    chatActivityRegistry.resolveBackgroundAttention(view.escalationId);
    ipcMain.broadcast("chat:subagent-escalations", {
      chatId: view.chatId,
      escalations: subagentEscalationRegistryMain.listPendingForChatId(view.chatId),
    });
    chatProgressEvents.changed(view.chatId);
  },
});

async function resolveLiveResponseModelVerification() {
  const settings = await configStore.getSettings().catch(() => undefined);
  const subagentModels = parseSubagentModelSettings(settings?.subagentModels);
  return {
    enabled: subagentResponseModelVerifyEnabled() && subagentModels?.verifyResponseModel !== false,
    ...(subagentModels?.modelResponseAliases
      ? { aliases: subagentModels.modelResponseAliases }
      : {}),
  };
}

async function resolveLiveLspPrepassEnabled(): Promise<boolean> {
  const settings = await configStore.getSettings().catch(() => undefined);
  return resolveEffectiveSubagentWatchdogConfig(settings?.subagentWatchdog).lspPrepass;
}

const backgroundRetryResumeMain = createBackgroundRetryResumeAdapter({
  getChat: (chatId) => chatStore.getMeta(chatId),
  getWorkspace: (workspaceId) => configStore.getWorkspace(workspaceId),
  validateWorkspace: assertManagedWorktreeAdmission,
  resolveRuntime: (providerId, modelId, chatId) =>
    resolveModelRuntime(providerId, modelId, undefined, chatId),
  readPriorTranscript: async (chatId, runId) => {
    const transcript = await subagentTranscriptStore.read(chatId, runId);
    if (!transcript) return undefined;
    return transcript.entries
      .map((entry) => (entry.kind === "task" ? `Task: ${entry.text}` : entry.text))
      .filter(Boolean)
      .join("\n\n");
  },
  worktreeManager: subagentWorktreeManagerMain,
  launch: (input) => backgroundSubagentMain.launch(input),
  fileMutatorBinary: resolveSubagentFileMutatorBinary(),
  shellBinary: resolveSubagentShellRunnerBinary(),
  store: subagentRunStore,
  workspaceOperationRegistry,
  writeEnabled: subagentChildWriteEnabled,
  shellEnabled: subagentChildShellEnabled,
  worktreeEnabled: subagentWorktreeEnabled,
  structuredOutputEnabled: subagentStructuredOutputEnabled,
  acceptanceGatesEnabled: subagentAcceptanceGatesEnabled,
  resolveOutputSchema: (runId, scope) => backgroundSubagentMain.getOutputSchemaForRun(runId, scope),
  resolveAcceptanceSpec: (runId, scope) =>
    backgroundSubagentMain.getAcceptanceSpecForRun(runId, scope),
  resolveResponseModelVerification: resolveLiveResponseModelVerification,
  resolveLspPrepassEnabled: resolveLiveLspPrepassEnabled,
});

const shouldNotifyKeepAwake = createSubagentKeepAwakeTransitionFilter();

/**
 * Production Electron main-process singleton for background subagent runs.
 * Owns app-lifetime reconciliation, live child execution, transcript capture,
 * managed subagent worktrees, chat deletion / workspace revocation invalidation,
 * and bounded quit shutdown.
 */
export const backgroundSubagentMain = createBackgroundSubagentRuntimeV2({
  store: subagentRunStore,
  worktreeManager: subagentWorktreeManagerMain,
  escalationRegistry: subagentEscalationRegistryMain,
  onPostEscalationNotice: (notice) =>
    backgroundSubagentNoticesMain.postEscalationNotice(notice).then(() => undefined),
  runChild: runProductionSubagentChild,
  runAcceptanceReviewer: async (input) => {
    const liveWorkspace = await configStore.getWorkspace(input.authority.workspaceId);
    if (!liveWorkspace || liveWorkspace.permission === "none") {
      throw new Error(
        "Workspace access has been revoked; acceptance reviewer cannot inspect files.",
      );
    }
    const fresh = createFreshSubagentContext({
      chatId: input.authority.chatId,
      generationId: input.authority.generationId,
    });
    const responseModelVerification = await resolveLiveResponseModelVerification();
    const lspPrepassEnabled = await resolveLiveLspPrepassEnabled();
    return runProductionSubagentChild({
      authority: {
        generationId: input.authority.generationId,
        chatId: input.authority.chatId,
        workspaceId: input.authority.workspaceId,
      },
      execution: "foreground",
      runId: input.reviewerRunId,
      childId: `child-${input.reviewerRunId}`,
      groupId: `accept-review-${input.reviewerRunId}`,
      runtime: input.runtime,
      thinkingLevel: input.thinkingLevel,
      responseModelVerification,
      lspPrepassEnabled,
      workspaceRoot: input.workspaceRoot,
      // Reviewer role + read-only V2 authority lock writes/shell/web/MCP/delegation off;
      // "ask" exposes only the read tools in inheritedCeiling while respecting live access.
      permission: "ask",
      inheritedCeiling: input.inheritedCeiling,
      v2Authority: input.authority,
      currentV2Authority: () => (input.signal.aborted ? undefined : input.authority),
      context: {
        mode: fresh.mode,
        revisionHash: fresh.revisionHash,
        messages: cloneSubagentContextMessages(fresh, input.runtime),
      },
      request: input.request,
      signal: input.signal,
    });
  },
  recordAcceptance: async (record) => {
    await subagentRunStore.upsertAcceptanceRecord(record);
  },
  createTranscript: createSubagentTranscriptFactory(subagentTranscriptStore, {
    onError: (error) => {
      logger.warn("subagents", "Could not save a background helper conversation.", error);
    },
  }),
  abortChatChildren: (chatId) => {
    chatActivityRegistry.settleBackgroundSubagentsForChat(chatId);
    subagentRuntimeRegistry.abortChat(chatId);
  },
  abortWorkspaceChildren: (workspaceId) => {
    subagentRuntimeRegistry.abortWorkspace(workspaceId);
  },
  onStoppedByCaller: (scope, runId) =>
    backgroundSubagentNoticesMain.markStoppedByCaller(scope, runId),
  retryBackgroundRun: (input) => backgroundRetryResumeMain.retry(input),
  resumeBackgroundRun: (input) => backgroundRetryResumeMain.resume(input),
  onSnapshot: (snapshot) => {
    if (isSubagentRunStateTerminal(snapshot.state)) {
      chatActivityRegistry.settleBackgroundSubagent(snapshot.runId);
    } else {
      chatActivityRegistry.beginBackgroundSubagent(snapshot.runId, snapshot.chatId);
    }
    if (shouldNotifyKeepAwake(snapshot)) {
      peekLoadedSubsystem("keepAwake")?.notifyInputsChanged?.();
    }
    ipcMain.broadcast("chat:subagents", {
      streamId: snapshot.generationId,
      snapshot,
    });
    chatProgressEvents.changed(snapshot.chatId);
    subagentNotificationsMain.notify(snapshot);
  },
});

/**
 * Production coalesced completion-notice & wakeup service for background
 * subagents. Shares `NoticeDelivery`'s `MAX_WAKES_PER_CHAT_PER_HOUR = 6`
 * budget and marks `noticeDelivered = true` via CAS on delivery.
 */
export const backgroundSubagentNoticesMain = new BackgroundSubagentNotices({
  listRuns: () => backgroundSubagentMain.listAllRuns(),
  listRunsForChat: (chatId) => backgroundSubagentMain.listRunsForChat(chatId),
  getRun: (runId) => backgroundSubagentMain.getRun(runId),
  markNoticeDelivered: async (run) => {
    const res = await backgroundSubagentMain.markNoticeDelivered(run.snapshot.runId, {
      chatId: run.snapshot.chatId,
      workspaceId: run.snapshot.workspaceId,
    });
    return res.changed;
  },
  post: async (post) =>
    (await import("../follow-through/notice-delivery-main.js")).noticeDelivery.post(post),
  setTimer: (run, ms) => {
    const timer = setTimeout(run, ms);
    timer.unref?.();
    return timer;
  },
  clearTimer: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
  onError: (error) =>
    logger.warn("subagents", "Could not deliver a background helper completion notice.", error),
});

backgroundSubagentMain.onTerminal((run) => backgroundSubagentNoticesMain.onTerminal(run));

export const workflowProcessRegistryMain = createWorkflowProcessRegistry();

async function resolveDesktopLiveWorkflowAuthority(input: {
  readonly workflow: WorkflowRunRecordV2;
  readonly chatId: string;
  readonly workspaceId: string;
}) {
  const chat = await chatStore.getMeta(input.chatId);
  if (!chat || chat.id !== input.chatId || chat.botId || chat.ephemeral || chat.owner) {
    return {
      allowed: false as const,
      reason: "Chat is unavailable or does not permit workflow resume.",
    };
  }
  if (persistedChatWorkspaceId(chat.workspaceId) !== input.workspaceId) {
    return {
      allowed: false as const,
      reason: "Chat moved to a different workspace; workflow cannot resume across workspaces.",
    };
  }
  const workspace = await configStore.getWorkspace(input.workspaceId);
  if (!workspace || workspace.permission === "none") {
    return {
      allowed: false as const,
      reason: 'Workspace access is unavailable or set to "none".',
    };
  }
  try {
    await assertManagedWorktreeAdmission(workspace);
  } catch (error) {
    return {
      allowed: false as const,
      reason:
        error instanceof Error ? error.message : "Workspace admission failed on workflow resume.",
    };
  }
  const permittedCapabilities: WorkflowStepCapabilitiesV2 = {
    workspaceRead: true,
    workspaceWrite: subagentChildWriteEnabled(),
    shell: subagentChildShellEnabled(),
    web: subagentChildWebEnabled(),
    delegation: false,
  };
  const requiresAskApproval =
    workspace.permission === "ask" && workflowHasUncompletedMutatingSteps(input.workflow);
  return {
    allowed: true as const,
    permittedCapabilities,
    ...(requiresAskApproval
      ? {
          requiresAskApprovalForRemainingSteps: true,
          pendingApprovalReason:
            "Remaining workflow steps require fresh human approval before resuming.",
        }
      : {}),
  };
}

async function surfaceWorkflowNeedsAttention(prepared: PreparedWorkflowResumeV2): Promise<void> {
  const attentionKey = `wf-resume-${prepared.workflow.workflowId}`;
  chatActivityRegistry.requestBackgroundAttention(
    attentionKey,
    prepared.workflow.workflowId,
    prepared.workflow.chatId,
    "approval",
  );
  chatProgressEvents.changed(prepared.workflow.chatId);
  const { noticeDelivery } = await import("../follow-through/notice-delivery-main.js");
  const summary =
    prepared.pendingApprovalReason ??
    "Remaining workflow steps require fresh human approval before resuming.";
  await noticeDelivery
    .post({
      chatId: prepared.workflow.chatId,
      notice: agentNotice({
        source: "subagent",
        tone: "info",
        title: "Workflow needs approval to resume",
        summary,
      }),
      text: `Workflow "${prepared.workflow.descriptor.label ?? prepared.workflow.workflowId}" (workflowId: ${prepared.workflow.workflowId}) is paused waiting for fresh approval before resuming: ${summary}`,
      wake: false,
    })
    .catch(() => undefined);
}

/** How long one look at the resume turn waits before looking again; not a limit on the turn. */
const WORKFLOW_RESUME_TURN_PROBE_MS = 60_000;

/**
 * Resume runs in a chat turn that calls `subagent({ action: "resume_workflow" })`,
 * so the prior record keeps its resumable terminal state (never a phantom
 * "running"). The notice goes to a turn that may make that call (a running
 * turn that can, or a resume turn started for it), and the handoff succeeds
 * only when that call takes the workflow's claim (`acknowledgeWorkflowResumeClaim`).
 */
const workflowResumeHandoffs = new WorkflowResumeHandoffs({
  getWorkflowRun: (workflowId) => subagentRunStore.getWorkflowRun(workflowId),
  upsertWorkflowRun: (record) => subagentRunStore.upsertWorkflowRun(record),
  deliver: createWorkflowResumeTurnDelivery({
    start: async (post, workflowId) => {
      const { startWorkflowResumeTurnMain } =
        await import("../follow-through/notice-delivery-main.js");
      return startWorkflowResumeTurnMain(post, workflowId);
    },
    // Follows the run that took the notice, not the chat: a turn that is
    // still thinking is never mistaken for one that ended.
    turnSettled: async (streamId) => {
      const { llmClient } = await import("../llm-client.js");
      return llmClient.waitForGenerationEnd(streamId, WORKFLOW_RESUME_TURN_PROBE_MS);
    },
    onChanged: (chatId) => chatProgressEvents.changed(chatId),
  }),
});

/** A chat turn's `resume_workflow` took the claim for `workflowId`: its handoff counts as resumed. */
export function acknowledgeWorkflowResumeClaim(workflowId: string): void {
  workflowResumeHandoffs.claimed(workflowId);
}

/**
 * Interactive attended desktop startup 24h auto-resume (D6).
 * Runs after V2 store startup reconciliation and pending chat deletion cleanup.
 */
export async function runDesktopStartupWorkflowAutoResume(): Promise<void> {
  if (subagentRunStore.selection !== "v2" || !subagentWorkflowResumeEnabled()) return;
  const settings = await configStore.getSettings().catch(() => undefined);
  const subagentModels = parseSubagentModelSettings(settings?.subagentModels);
  const autoResumeOnReopen = subagentModels?.autoResumeOnReopen !== false;
  const worktreeInspector = createWorkflowWorktreeInspector(subagentWorktreeManagerMain);
  const result = await runStartupWorkflowAutoResume({
    store: subagentRunStore,
    autoResumeOnReopen,
    ownerId: `desktop-startup-${process.pid}`,
    processRegistry: workflowProcessRegistryMain,
    resolveExpectedBaseGitHeadSha: async (wf) => {
      const ws = await configStore.getWorkspace(wf.workspaceId).catch(() => undefined);
      return ws?.folderPath ? readGitHeadSha(ws.folderPath) : undefined;
    },
    inspectWorktree: worktreeInspector,
    resolveLiveAuthority: ({ workflow, chatId, workspaceId }) =>
      resolveDesktopLiveWorkflowAuthority({ workflow, chatId, workspaceId }),
    executeResumedWorkflow: (prepared) => workflowResumeHandoffs.handOff(prepared, "auto_resume"),
    onNeedsAttention: (prepared) => surfaceWorkflowNeedsAttention(prepared),
  });
  if (
    result.resumedWorkflowIds.length > 0 ||
    result.pausedNeedsAttentionWorkflowIds.length > 0 ||
    result.rejected.length > 0
  ) {
    logger.info(
      "subagents",
      `Startup workflow auto-resume: resumed=${result.resumedWorkflowIds.length} needs_attention=${result.pausedNeedsAttentionWorkflowIds.length} rejected=${result.rejected.length}`,
    );
  }
}

let controlsInstalled = false;

/**
 * Bind `backgroundSubagentMain` and the production retry adapter onto
 * `subagentControlMainV2`. Idempotent across repeated calls.
 */
export function installBackgroundSubagentMainControls(): void {
  if (controlsInstalled) return;
  controlsInstalled = true;
  subagentControlMainV2.installBackgroundControl({
    hasRun: (runId) => backgroundSubagentMain.hasRun(runId),
    trackedRun: (runId) => backgroundSubagentMain.trackedRun(runId),
    executeForChat: (scope, request) => backgroundSubagentMain.manageForChat(scope, request),
    stopForChat: (scope, runId) => backgroundSubagentMain.stopForChat(scope, runId),
  });
  const worktreeInspector = createWorkflowWorktreeInspector(subagentWorktreeManagerMain);
  subagentControlMainV2.installWorkflowResumeHandler(
    async ({ scope, workflowId, ownerDocumentId }) => {
      const workspace = await configStore.getWorkspace(scope.workspaceId).catch(() => undefined);
      const expectedBaseGitHeadSha = workspace?.folderPath
        ? await readGitHeadSha(workspace.folderPath)
        : undefined;
      const prepared = await prepareWorkflowResumeV2({
        store: subagentRunStore,
        workflowId,
        targetChatId: scope.chatId,
        targetWorkspaceId: scope.workspaceId,
        mode: "explicit_resume",
        ownerId: ownerDocumentId ?? `chat-${scope.chatId}`,
        processRegistry: workflowProcessRegistryMain,
        ...(expectedBaseGitHeadSha !== undefined ? { expectedBaseGitHeadSha } : {}),
        inspectWorktree: worktreeInspector,
        resolveLiveAuthority: ({ workflow, chatId, workspaceId }) =>
          resolveDesktopLiveWorkflowAuthority({ workflow, chatId, workspaceId }),
      });
      try {
        if (prepared.status === "needs_attention") {
          await surfaceWorkflowNeedsAttention(prepared);
          return {
            workflowId: prepared.workflow.workflowId,
            status: "needs_attention" as const,
            reusedStepsCount: prepared.reusedSteps.size,
            nextResumeChainDepth: prepared.nextResumeChainDepth,
            ...(prepared.pendingApprovalReason !== undefined
              ? { pendingApprovalReason: prepared.pendingApprovalReason }
              : {}),
          };
        }
        await workflowResumeHandoffs.handOff(prepared, "explicit_resume");
        return {
          workflowId: prepared.workflow.workflowId,
          status: "resumed" as const,
          reusedStepsCount: prepared.reusedSteps.size,
          nextResumeChainDepth: prepared.nextResumeChainDepth,
        };
      } finally {
        await prepared.releaseClaim().catch(() => undefined);
      }
    },
  );
  subagentControlMainV2.installForegroundWorktreeDiscard(async ({ scope, runId, confirmed }) => {
    const existing = (await subagentRunStore.getWithEffectActivity(runId, scope.chatId))?.snapshot;
    if (
      !existing ||
      existing.version !== 2 ||
      existing.execution !== "foreground" ||
      existing.chatId !== scope.chatId ||
      existing.workspaceId !== scope.workspaceId ||
      !isSubagentRunStateTerminal(existing.state)
    ) {
      throw new Error(
        "Only terminal foreground subagent runs in this chat can discard a worktree.",
      );
    }
    const record = await subagentWorktreeManagerMain.getRecord(runId);
    if (!record || record.chatId !== scope.chatId || record.workspaceId !== scope.workspaceId) {
      throw new Error("No managed worktree is owned by this subagent run.");
    }
    const worktreeSummary = await subagentWorktreeManagerMain.discardWorktree({
      runId,
      chatId: scope.chatId,
      workspaceId: scope.workspaceId,
      confirmed,
    });
    const updated = {
      ...existing,
      revision: existing.revision + 1,
      worktreeSummary,
    };
    await subagentRunStore.upsert(updated);
    ipcMain.broadcast("chat:subagents", {
      streamId: updated.generationId,
      snapshot: updated,
    });
    chatProgressEvents.changed(updated.chatId);
    return { snapshot: updated, worktreeSummary };
  });
  subagentControlMainV2.installRetryPreparation(
    createSubagentRetryPreparationAdapterV2({
      store: subagentRunStore,
      control: subagentControlMainV2,
      getChat: (chatId) => chatStore.get(chatId),
      getWorkspace: (workspaceId) => configStore.getWorkspace(workspaceId),
      validateWorkspace: assertManagedWorktreeAdmission,
      resolveRuntime: (providerId, modelId, chatId) =>
        resolveModelRuntime(providerId, modelId, undefined, chatId),
      runChild: runProductionSubagentChild,
      resolveResponseModelVerification: resolveLiveResponseModelVerification,
      resolveLspPrepassEnabled: resolveLiveLspPrepassEnabled,
      writeEnabled: subagentChildWriteEnabled,
      fileMutatorBinary: resolveSubagentFileMutatorBinary(),
      forkOverflowProfileRoot: app.getPath("userData"),
      createTranscript: createSubagentTranscriptFactory(subagentTranscriptStore, {
        onError: (error) => {
          logger.warn("subagents", "Could not save a retried helper conversation.", error);
        },
      }),
      onSnapshot: (snapshot) => {
        ipcMain.broadcast("chat:subagents", {
          streamId: snapshot.generationId,
          snapshot,
        });
        chatProgressEvents.changed(snapshot.chatId);
      },
    }),
  );
}

const backgroundReadinessGate = createBackgroundSubagentReadinessGate({
  installControls: installBackgroundSubagentMainControls,
  initializeStore: () => subagentRunStore.initialize(),
  reconcileStartup: () => backgroundSubagentMain.reconcileStartup(),
});

/**
 * Record that desktop startup has already run `backgroundSubagentMain.reconcileStartup()`,
 * so subsequent lazy `ensureBackgroundSubagentReady()` calls never interrupt live helpers.
 */
export function noteBackgroundSubagentStartupReconciled(): void {
  backgroundReadinessGate.noteStartupReconciled();
}

/**
 * Idempotently install `subagentControlMainV2` handlers, initialize `subagentRunStore`,
 * and run one-time startup reconciliation when cold boot skipped pre-admission loading.
 */
export async function ensureBackgroundSubagentReady(): Promise<void> {
  await backgroundReadinessGate.ensureReady();
}

registerLoadedSubsystem("backgroundSubagents", {
  backgroundSubagentMain,
  backgroundSubagentNoticesMain,
  subagentWorktreeManagerMain,
});
