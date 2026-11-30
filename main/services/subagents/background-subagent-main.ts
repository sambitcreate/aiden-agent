import { ipcMain, logger } from "../../platform.js";
import { chatProgressEvents } from "../chat-progress-events.js";
import { chatStore } from "../chat-store.js";
import { configStore } from "../config-store.js";
import { ensureUserDataDir } from "../data-store.js";
import { gitInvalidateWorktreeDisplayCache } from "../git.js";
import { assertManagedWorktreeAdmission } from "../managed-worktree-admission.js";
import { resolveModelRuntime } from "../model-runtime.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { BackgroundSubagentNotices } from "./background-subagent-notices.js";
import { subagentRuntimeRegistry } from "./child-agent-runtime.js";
import { subagentChildWriteEnabled } from "./feature-flag.js";
import { runProductionSubagentChild } from "./subagent-child-runtime.js";
import { subagentControlMainV2 } from "./subagent-control-main.js";
import { resolveSubagentFileMutatorBinary } from "./subagent-file-mutator-io.js";
import { createSubagentRetryPreparationAdapterV2 } from "./subagent-retry-v2.js";
import { subagentRunStore, subagentTranscriptStore } from "./subagent-run-store.js";
import { createSubagentTranscriptFactory } from "./subagent-transcript-store.js";
import { createSubagentWorktreeManager } from "./subagent-worktree-manager.js";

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

/**
 * Production Electron main-process singleton for background subagent runs.
 * Owns app-lifetime reconciliation, live child execution, transcript capture,
 * managed subagent worktrees, chat deletion / workspace revocation invalidation,
 * and bounded quit shutdown.
 */
export const backgroundSubagentMain = createBackgroundSubagentRuntimeV2({
  store: subagentRunStore,
  worktreeManager: subagentWorktreeManagerMain,
  runChild: runProductionSubagentChild,
  createTranscript: createSubagentTranscriptFactory(subagentTranscriptStore, {
    onError: (error) => {
      logger.warn("subagents", "Could not save a background helper conversation.", error);
    },
  }),
  abortChatChildren: (chatId) => {
    subagentRuntimeRegistry.abortChat(chatId);
  },
  abortWorkspaceChildren: (workspaceId) => {
    subagentRuntimeRegistry.abortWorkspace(workspaceId);
  },
  onSnapshot: (snapshot) => {
    ipcMain.broadcast("chat:subagents", {
      streamId: snapshot.generationId,
      snapshot,
    });
    chatProgressEvents.changed(snapshot.chatId);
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
      writeEnabled: subagentChildWriteEnabled,
      fileMutatorBinary: resolveSubagentFileMutatorBinary(),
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
