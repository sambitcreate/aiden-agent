import { BrowserWindow, Notification } from "electron";
import { isSubagentRunStateTerminal } from "../../../renderer/shared/subagent-runs.js";
import { app, ipcMain, logger } from "../../platform.js";
import { requestAppPath } from "../app-navigation.js";
import { chatActivityRegistry } from "../chat-activity.js";
import { chatProgressEvents } from "../chat-progress-events.js";
import { chatStore } from "../chat-store.js";
import { configStore } from "../config-store.js";
import { ensureUserDataDir } from "../data-store.js";
import { gitInvalidateWorktreeDisplayCache } from "../git.js";
import { assertManagedWorktreeAdmission } from "../managed-worktree-admission.js";
import { resolveModelRuntime } from "../model-runtime.js";
import { createBackgroundRetryResumeAdapter } from "./background-retry-resume-v2.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { BackgroundSubagentNotices } from "./background-subagent-notices.js";
import { subagentRuntimeRegistry } from "./child-agent-runtime.js";
import {
  subagentAcceptanceGatesEnabled,
  subagentChildShellEnabled,
  subagentChildWriteEnabled,
  subagentResponseModelVerifyEnabled,
  subagentStructuredOutputEnabled,
  subagentWorktreeEnabled,
} from "./feature-flag.js";
import { parseSubagentModelSettings } from "./subagent-model-selection.js";
import { resolveEffectiveSubagentWatchdogConfig } from "./watchdog/subagent-watchdog-core.js";
import {
  cloneSubagentContextMessages,
  createFreshSubagentContext,
} from "./forked-context.js";
import { runProductionSubagentChild } from "./subagent-child-runtime.js";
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
    enabled:
      subagentResponseModelVerifyEnabled() &&
      subagentModels?.verifyResponseModel !== false,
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
  getChat: (chatId) => chatStore.get(chatId),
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
      throw new Error("Only terminal foreground subagent runs in this chat can discard a worktree.");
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
