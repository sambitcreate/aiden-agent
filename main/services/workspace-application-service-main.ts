import { publishAppControlsChanged } from "./app-controls-events-main.js";
import * as fs from "node:fs/promises";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { logger, shell } from "../platform.js";
import { chatStore } from "./chat-store.js";
import { configStore } from "./config-store.js";
import { ensureUserDataDir } from "./data-store.js";
import { lazyLlmLifecycleClient } from "./llm-turn-gates-main.js";
import { scheduleService } from "./schedule-service.js";
import { createScratchWorkspaceDirectory } from "./scratch-workspace.js";
import { workspaceGitWatcher } from "./workspace-git-watcher-main.js";
import { workspaceArtifactStore } from "./workspace-artifacts/main.js";
import { designGrants } from "./design-canvas/grants-main.js";
import { designCanvasLoader } from "./design-canvas/lazy-main.js";
import { closeWorkspaceFollowThrough } from "./follow-through/follow-through-main.js";
import { workspaceMutationGate } from "./workspace-mutation-gate.js";
import { workspaceOperationRegistry } from "./workspace-operation-registry.js";
import { workspaceFolderMissing } from "./workspace-folder-presence.js";
import {
  createWorkspaceApplicationService,
  defaultWorkspaceId,
} from "./workspace-application-service.js";

export const workspaceApplicationService = createWorkspaceApplicationService({
  configStore,
  onChanged: publishAppControlsChanged,
  llmClient: lazyLlmLifecycleClient,
  scheduleService,
  terminalService: {
    closeForWorkspace: (workspaceId) => {
      peekLoadedSubsystem("terminalService")?.closeForWorkspace(workspaceId);
    },
  },
  browserService: {
    closeForWorkspace: (workspaceId) => {
      peekLoadedSubsystem("browserService")?.closeForWorkspace(workspaceId);
    },
  },
  gitWatcher: workspaceGitWatcher,
  workspaceArtifacts: workspaceArtifactStore,
  approvalRules: {
    forgetWorkspace: async (workspaceId) => {
      const { approvalRules } = await import("./approval-rules/store-main.js");
      await approvalRules.forgetOwner({ kind: "workspace", workspaceId });
    },
  },
  toolApprovalRules: {
    forgetWorkspace: async (workspaceId) => {
      const { toolApprovalRules } = await import("./tool-approval-rules-main.js");
      await toolApprovalRules.forgetWorkspace(workspaceId);
    },
  },
  designGrants,
  designCanvas: {
    removeWorkspace: (workspaceId, folderPath) =>
      designCanvasLoader.run(({ designCanvasWorkspaceCleanup }) =>
        designCanvasWorkspaceCleanup.removeWorkspace(workspaceId, folderPath),
      ),
    forgetWorkspaceApps: (workspaceId, folderPath) =>
      designCanvasLoader.run(({ designCanvasWorkspaceCleanup }) =>
        designCanvasWorkspaceCleanup.forgetWorkspaceApps(workspaceId, folderPath),
      ),
  },
  trackDesignOperation: (work) => designCanvasLoader.track(work),
  followThrough: { closeForWorkspace: closeWorkspaceFollowThrough },
  workspaceMutationGate,
  workspaceOperationRegistry,
  createScratchWorkspaceDirectory,
  realpath: (value) => fs.realpath(value),
  stat: (value) => fs.stat(value, { bigint: true }),
  removeEmptyDirectory: (value) => fs.rmdir(value),
  noWorkspace: {
    createDirectory: async () =>
      createScratchWorkspaceDirectory(await ensureUserDataDir("chat-folders")),
    workspaceIdsWithChats: async () =>
      new Set(
        (await chatStore.list())
          .map((chat) => chat.workspaceId)
          .filter((id): id is string => Boolean(id)),
      ),
    chatIdsIn: async (workspaceId) =>
      (await chatStore.list())
        .filter((chat) => chat.workspaceId === workspaceId)
        .map((chat) => chat.id),
    trash: (folderPath) => shell.trashItem(folderPath),
  },
  folderMissing: (workspace) => workspaceFolderMissing(workspace),
  beginFolderMemoryMove: async (workspaceId, previousFolderPath, nextFolderPath) => {
    const { beginFolderMemoryMove } = await import("./folder-memory-moves-main.js");
    return beginFolderMemoryMove(workspaceId, previousFolderPath, nextFolderPath);
  },
  afterFolderChanged: async (workspace) => {
    // Imported late: the chat service is built on this one.
    const { chatApplicationService } = await import("./chat-application-service-main.js");
    await chatApplicationService.workspaceFolderChanged(workspace);
  },
  createId: defaultWorkspaceId,
  now: Date.now,
  logError: (area, message, error) => logger.error(area, message, error),
});
