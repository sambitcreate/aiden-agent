import { ipcMain, logger } from "../../platform.js";
import { chatStore } from "../chat-store.js";
import { configStore } from "../config-store.js";
import { assertManagedWorktreeAdmission } from "../managed-worktree-admission.js";
import { resolveModelRuntime } from "../model-runtime.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { subagentRuntimeRegistry } from "./child-agent-runtime.js";
import { subagentChildWriteEnabled } from "./feature-flag.js";
import { runProductionSubagentChild } from "./subagent-child-runtime.js";
import { subagentControlMainV2 } from "./subagent-control-main.js";
import { resolveSubagentFileMutatorBinary } from "./subagent-file-mutator-io.js";
import { createSubagentRetryPreparationAdapterV2 } from "./subagent-retry-v2.js";
import { subagentRunStore, subagentTranscriptStore } from "./subagent-run-store.js";
import { createSubagentTranscriptFactory } from "./subagent-transcript-store.js";

/**
 * Production Electron main-process singleton for background subagent runs.
 * Owns app-lifetime reconciliation, live child execution, transcript capture,
 * chat deletion / workspace revocation invalidation, and bounded quit shutdown.
 */
export const backgroundSubagentMain = createBackgroundSubagentRuntimeV2({
  store: subagentRunStore,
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
  },
});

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
      },
    }),
  );
}
