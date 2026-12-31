import { randomUUID } from "node:crypto";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { ipcMain, logger } from "../platform.js";
import { chatStore } from "./chat-store.js";
import { configStore } from "./config-store.js";
import { displayImageArtifactStore } from "./display-image-artifact-store.js";
import { generativeUiArtifactStore } from "./generative-ui-artifact-store.js";
import { lazyLlmLifecycleClient } from "./llm-turn-gates-main.js";
import { piCompactionSessionStore } from "./pi-compaction-session-store.js";
import { piRuntimeEffectStore } from "./pi-runtime-effect-store.js";
import { subagentRunStore } from "./subagents/subagent-run-store.js";
import { workspaceMutationGate } from "./workspace-mutation-gate.js";
import { workspaceOperationRegistry } from "./workspace-operation-registry.js";
import { createChatApplicationService } from "./chat-application-service.js";
import { memoryStore } from "./memory-store-main.js";
import { forgetChatPromptCacheState } from "./chat-prompt-cache-state.js";
import { remoteAttachmentStore } from "./aiden-remote-attachments-main.js";
import { toolOutputStore } from "./tool-output-store.js";
import { scheduleStore } from "./schedule-store.js";
import { chatPullRequestStore } from "./chat-pull-request-store-main.js";
import { pruneDeletedChatCheckpoints } from "./git-turn-checkpoints.js";
import { designGrants } from "./design-canvas/grants-main.js";
import { designCanvasLoader } from "./design-canvas/lazy-main.js";
import { designRefusedWorkspaces } from "./design-canvas/refused-workspaces.js";
import { DESIGN_CANVAS_UPDATED_CHANNEL } from "../handlers/design-canvas.js";
import { cancelVisualSnapshots } from "./visual-snapshot-service.js";
import {
  beginFollowThroughMove,
  deleteChatFollowThrough,
  restoreChatFollowThrough,
} from "./follow-through/follow-through-main.js";
import { interruptedWaits } from "./interrupted-waits-main.js";
import { deleteChatLinks } from "./chat-orchestration/child-chats-main.js";
import { detachedPromptLog } from "./chat-pending-attention-main.js";
import { workspaceApplicationService } from "./workspace-application-service-main.js";
import { chatReadMarkers } from "./chat-read-markers-main.js";
import { chatTriage } from "./chat-triage-main.js";

export const chatApplicationService = createChatApplicationService({
  chatStore,
  configStore,
  llmClient: lazyLlmLifecycleClient,
  displayImageArtifactStore,
  generativeUiArtifactStore,
  mcpApps: {
    deleteChat: async (chatId) => (await import("./mcp-apps-main.js")).deleteChatMcpApps(chatId),
  },
  workspaceMutationGate,
  workspaceOperationRegistry,
  subagentRunStore,
  piRuntimeEffectStore,
  piCompactionSessionStore,
  chatPullRequestStore,
  deleteChatTurnCheckpoints: (chatId, folderPath) =>
    pruneDeletedChatCheckpoints(folderPath, chatId, (message, error) =>
      logger.warn("git", message, error),
    ),
  designCanvasCleanup: {
    forgetChat: (chatId, workspaceId, scope) =>
      designCanvasLoader.run(({ designCanvasChatCleanup }) =>
        designCanvasChatCleanup.forgetChat(chatId, workspaceId, scope),
      ),
  },
  designCanvasCarry: {
    carry: (input) =>
      designCanvasLoader.run(({ designCanvasCarry }) => designCanvasCarry.carry(input)),
  },
  trackDesignOperation: (work) => designCanvasLoader.track(work),
  designGrants,
  // 5b (S238): design mode off, a move and a delete end the chat's DESIGN.md watches with its grant.
  designStylesWatch: {
    clearChat: (chatId) => {
      peekLoadedSubsystem("designCanvas")?.designMdWatcher.clearChat(chatId);
    },
  },
  designModeConsent: {
    forgetDecline: (chatId) => {
      peekLoadedSubsystem("designCanvas")?.designModeConsent.forgetDecline(chatId);
    },
  },
  designRefusedWorkspaces,
  // Tracked whichever way design mode turned on, so the chat's canvas writes wait for its claim.
  designPagesOnEntry: (chat, workspaceRoot) =>
    designCanvasLoader.run(
      async ({
        designCanvasStore,
        designCanvasViews,
        recentWrittenPages,
        designPendingEntries,
        designTitleFollow,
        designLiveChats,
        designAppServers,
      }) => {
        const [
          { createDesignEntry },
          { readCanvasConfig },
          { designLiveEnabled },
          { reportAnalyticsEvent },
          { deviceBucket },
        ] = await Promise.all([
          import("./design-canvas/entry.js"),
          import("./design-canvas/canvas-config.js"),
          import("./studio/feature-flags.js"),
          import("./analytics/analytics-report.js"),
          import("../../renderer/shared/design-canvas/app-devices.js"),
        ]);
        const enter = createDesignEntry({
          store: designCanvasStore,
          views: designCanvasViews,
          recent: recentWrittenPages,
          pending: designPendingEntries,
          titleFollow: designTitleFollow,
          isLive: designLiveChats,
          designModeOn: async (chatId) => (await chatStore.getMeta(chatId))?.designMode === true,
          broadcast: (update) => ipcMain.broadcast(DESIGN_CANVAS_UPDATED_CHANNEL, update),
          focus: (request) => ipcMain.broadcast("designCanvas:focus", request),
          newId: randomUUID,
          // 3b (S83): the chat's route files, or a single app's `/`, land as live frames.
          ...(designLiveEnabled()
            ? {
                live: {
                  snapshot: (workspaceId: string) => designAppServers.snapshot(workspaceId),
                  readConfig: readCanvasConfig,
                  onAppFrameAdded: (viewportWidth: number) =>
                    reportAnalyticsEvent("design_app_frame_added", {
                      source: "aiden",
                      device_bucket: deviceBucket(viewportWidth),
                    }),
                },
              }
            : {}),
        });
        return enter(chat, workspaceRoot);
      },
    ),
  visualSnapshots: { cancelChat: cancelVisualSnapshots },
  followThrough: {
    beginMove: beginFollowThroughMove,
    deleteChat: deleteChatFollowThrough,
    restoreChat: restoreChatFollowThrough,
  },
  memoryStore,
  releaseChatContext: (chatId) => {
    // After the delete's durable boundary, so a rolled-back delete keeps its started chats linked.
    void deleteChatLinks(chatId).catch((error: unknown) =>
      logger.warn("chat-orchestration", "Could not forget a deleted chat's links.", error),
    );
    forgetChatPromptCacheState(chatId);
    peekLoadedSubsystem("contextPressure")?.forgetChatContextProfile(chatId);
    peekLoadedSubsystem("designCanvas")?.recentWrittenPages.forget(chatId);
    void import("./spending-main.js")
      .then(({ spending }) => spending.forgetChat(chatId))
      .catch(() => undefined);
    void interruptedWaits.forgetChat(chatId).catch(() => undefined);
    detachedPromptLog.clearChat(chatId);
  },
  invalidateChatWorkspaceContext: (chatId) => {
    forgetChatPromptCacheState(chatId);
    peekLoadedSubsystem("contextPressure")?.forgetChatContextProfile(chatId);
    peekLoadedSubsystem("designCanvas")?.recentWrittenPages.forget(chatId);
    detachedPromptLog.clearChat(chatId);
  },
  forgetDeletedChat: (chatId) => lazyLlmLifecycleClient.forgetDeletedChat(chatId),
  resetChatWorkspaceSession: (chatId) => lazyLlmLifecycleClient.resetChatWorkspaceSession(chatId),
  inboxState: { readMarkers: chatReadMarkers, triage: chatTriage },
  attachments: remoteAttachmentStore,
  afterChatRemoved: (workspaceId) =>
    workspaceApplicationService.releaseNoWorkspaceAfterChat(workspaceId),
  reserveNoWorkspace: () => workspaceApplicationService.reserveNewNoWorkspace(),
  scheduledTasks: {
    releaseOriginChat: async (chatId) => {
      const released = await scheduleStore.releaseOriginChat(chatId);
      for (const taskId of released) ipcMain.broadcast("schedule:updated", { taskId });
    },
    releaseMovedChat: async (chatId) => {
      const released = await scheduleStore.releaseMovedChat(chatId);
      for (const taskId of released) ipcMain.broadcast("schedule:updated", { taskId });
    },
  },
  toolOutputStore,
  logError: (area, message, error) => logger.error(area, message, error),
});
