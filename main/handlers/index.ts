import { registerAppControlHandlers } from "./app-controls.js";
/**
 * Handler Registration
 *
 * Register all your IPC handlers here
 */

import { appHandlers } from "./app.js";
import { registerProviderHandlers } from "./providers.js";
import { registerAcpHarnessHandlers } from "./acp-harnesses.js";
import { registerChatHistoryHandlers } from "./chats.js";
import { registerDesignWindowHandlers } from "./design-window.js";
import { registerChatGenerationHandlers } from "./chat.js";
import { registerWorkspaceHandlers } from "./workspaces.js";
import { registerPullRequestHandlers } from "./pull-requests.js";
import { registerWorkspaceArtifactHandlers } from "./workspace-artifacts.js";
import { chatStore } from "../services/chat-store.js";
import { configStore } from "../services/config-store.js";
import {
  notifyWorkspaceArtifactsChanged,
  workspaceArtifactFiles,
  workspaceArtifactRunner,
  workspaceArtifactStore,
} from "../services/workspace-artifacts/main.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { workspaceEnvironmentApplicationService } from "../services/workspace-environment-application-service-main.js";
import type { IpcMainInvokeEvent } from "electron";
import { registerAttachmentHandlers } from "./attachments.js";
import { registerChatImageActionHandlers } from "./chat-image-actions.js";
import { registerTranscriptImageHandlers } from "./transcript-images.js";
import { fetchTranscriptImage } from "../services/transcript-image-fetch.js";
import { registerPhase2Handlers } from "./phase2.js";
import { registerLocalVoiceHandlers } from "./local-voice.js";
import { registerTerminalHandlers } from "./terminal.js";
import { registerTitleProviderHandlers } from "./title-providers.js";
import { registerUsageHandlers } from "./usage.js";
import { registerProfileHandlers } from "./profile.js";
import { registerComputerUseHandlers } from "./computer-use.js";
import { registerFormFillHandlers } from "./form-fill.js";
import { registerImageGenerationHandlers } from "./image-generation.js";
import { registerUsageLimitHandlers } from "./usage-limits.js";
import { registerSpendingHandlers } from "./spending.js";
import { registerHookHandlers } from "./hooks.js";
import { registerSubagentAgentHandlers } from "./subagent-agents.js";
import { getSubagentAgentsService } from "../services/subagents/subagent-agents-service-main.js";
import { registerSubagentMemoryRefinementHandlers } from "./subagent-memory-refinements.js";
import { getSubagentMemoryRefinementsService } from "../services/subagents/subagent-memory-refinements-main.js";
import { registerSubagentWatchdogHandlers } from "./subagent-watchdog.js";
import { getSubagentWatchdogService } from "../services/subagents/watchdog/subagent-watchdog-service-main.js";
import { registerApprovalRuleHandlers } from "./approval-rules.js";
import { approvalRulesPage } from "../services/approval-rules/rules-page-main.js";
import { approvalRules } from "../services/approval-rules/store-main.js";
import { toolApprovalRules } from "../services/tool-approval-rules-main.js";
import { getHookService } from "../services/hooks/hook-service-main.js";
import { workspaceApplicationService } from "../services/workspace-application-service-main.js";
import { HOOKS_CHANGED_CHANNEL } from "../../renderer/shared/hooks-settings.js";
import { registerAnalyticsHandlers } from "./analytics.js";
import { analyticsService } from "../services/analytics/analytics-main.js";
import { registerDictationHandlers } from "./dictation.js";
import { registerQuickChatHandlers } from "./quick-chat.js";
import { registerScheduledTaskHandlers } from "./scheduled-tasks.js";
import { registerShortcutHandlers } from "./shortcuts.js";
import { registerTelegramHandlers } from "./telegram.js";
import { registerSubagentHandlers } from "./subagents.js";
import { registerAssistantLiveHandlers } from "./assistant-live.js";
import { registerAidenRemoteHandlers } from "./aiden-remote.js";
import { registerAidenMcpHandlers } from "./aiden-mcp.js";
import {
  aidenMcpChatProvenance,
  aidenMcpServerStatus,
  issueAidenMcpApp,
  listAidenMcpApps,
  revokeAidenMcpApp,
  setAidenMcpServerEnabled,
} from "../services/aiden-remote-service-main.js";
import { registerPeerHostHandlers } from "./peer-hosts.js";
import { registerLocalRunIpc } from "./local-runs-main.js";
import { registerChatPendingAttentionIpc } from "./chat-pending-attention-main.js";
import { registerBotHandlers } from "./bots.js";
import { registerBotBubbleHandlers } from "./bot-bubbles.js";
import { parseBotId } from "./bot-params.js";
import { botBubbleService } from "../services/bot-bubbles/bot-bubbles-main.js";
import { botBubbleOverlayAccess, botBubbleWindowPort, isBotBubbleOverlayEvent } from "../windows/bot-bubbles-window.js";
import { guardBotBubbleOverlayHandlers } from "../windows/bot-bubbles-overlay-access.js";
import { registerBotRoutineHandlers } from "./bot-routines.js";
import { registerBotComputerHandlers } from "./bot-computers.js";
import { botComputerHandlerDependencies } from "../services/bot-computers/bot-computers-main.js";
import { registerDiagnosticHandlers } from "./diagnostics.js";
import { registerStorageHandlers } from "./storage.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { registerBtwHandlers } from "./btw.js";
import { registerFollowThroughHandlers } from "./follow-through.js";
import { registerGoalHandlers } from "./goals.js";
import { declineGoalWindowRound, goalLoop, goalProposals, reportGoalWindowView, startGoalWindowRound } from "../services/goal/goal-main.js";
import { chatGenerationOwner } from "../services/chat-generation-owner.js";
import { registerChildChatsHandlers } from "./child-chats.js";
import { registerTtsHandlers } from "./tts.js";
import { registerDeviceHandlers } from "./devices.js";
import { registerCreateImagesIpc } from "./create-images/index.js";
import { registerDesignCanvasIpc } from "./design-canvas-main.js";
import { initializeAdvisorRuntime } from "../services/advisor-runtime-main.js";
import { initializeForkSummaries } from "../services/fork-summary-service-main.js";
import { usageLimits } from "../services/usage-limit-main.js";
import { spending } from "../services/spending-main.js";

import { ipcMain, logger } from "../platform.js";

export function registerHandlers(
  isMainWindow: (event: IpcMainInvokeEvent) => boolean,
  options?: {
    navigateMainWindow?: (path: string) => Promise<void>;
  },
): void {
  logger.info("handlers", "Registering IPC handlers...");

  // Register app handlers using ipcMain API
  ipcMain.handle("app:getInfo", async (_event) => {
    return await appHandlers.getInfo();
  });

  registerDiagnosticHandlers();
  initializeAdvisorRuntime();
  initializeForkSummaries();

  // AI chat client handlers
  registerProviderHandlers();
  registerAppControlHandlers();
  registerAcpHarnessHandlers();
  registerChatHistoryHandlers();
  registerDesignWindowHandlers();
  registerChatPendingAttentionIpc();
  registerChatGenerationHandlers();
  registerWorkspaceHandlers();
  registerPullRequestHandlers();
  registerWorkspaceArtifactHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    store: workspaceArtifactStore,
    workspaceExists: async (id) => Boolean(await configStore.getWorkspace(id)),
    notify: notifyWorkspaceArtifactsChanged,
    chatVisual: async (chatId, messageId, visualId) => {
      const chat = await chatStore.get(chatId);
      if (!chat) return null;
      const message = chat.messages.find((entry) => entry.id === messageId && entry.role === "assistant");
      return { chat, visual: message?.uiVisuals?.find((visual) => visual.id === visualId) };
    },
    files: workspaceArtifactFiles,
    owner: (event) => {
      const owner = rendererDocumentOwner(event as IpcMainInvokeEvent, () => new Error("Artifacts need the active window."));
      return `${owner.id}:${owner.documentId}`;
    },
    runner: workspaceArtifactRunner,
    runInWorkspace: (event, workspaceId, operation) =>
      workspaceEnvironmentApplicationService.run(
        rendererDocumentOwner(event as IpcMainInvokeEvent, () => new Error("Artifacts need the active window.")),
        workspaceId,
        ({ folderPath, workspace }, signal) => operation({ folderPath, permission: workspace.permission }, signal),
      ),
  });
  registerAttachmentHandlers();
  registerChatImageActionHandlers();
  registerTranscriptImageHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    owner: (event) => rendererDocumentOwner(event as IpcMainInvokeEvent, () => new Error("Image loading requires the active application window.")),
    fetch: fetchTranscriptImage,
  });
  registerPhase2Handlers();
  registerLocalVoiceHandlers();
  registerTerminalHandlers();
  registerTitleProviderHandlers();
  registerUsageHandlers();
  registerProfileHandlers();
  registerComputerUseHandlers();
  registerFormFillHandlers();
  registerImageGenerationHandlers();
  registerUsageLimitHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    limits: usageLimits,
  });
  registerSpendingHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    spending,
  });
  registerHookHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    service: getHookService,
    workspaces: async () =>
      (await workspaceApplicationService.list()).flatMap((workspace) =>
        workspace.folderPath && !workspace.noWorkspace ? [{ workspaceRoot: workspace.folderPath, name: workspace.name }] : [],
      ),
    broadcast: (change) => ipcMain.broadcast(HOOKS_CHANGED_CHANNEL, change),
    requireSender: (event) => {
      const inactive = () => new Error("Hooks settings need the active window.");
      if (!isMainWindow(event as IpcMainInvokeEvent)) throw inactive();
      rendererDocumentOwner(event as IpcMainInvokeEvent, inactive);
    },
  });
  registerSubagentAgentHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    service: getSubagentAgentsService,
    requireSender: (event) => {
      const inactive = () => new Error("Subagent settings need the active window.");
      if (!isMainWindow(event as IpcMainInvokeEvent)) throw inactive();
      rendererDocumentOwner(event as IpcMainInvokeEvent, inactive);
    },
  });
  registerSubagentMemoryRefinementHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    service: getSubagentMemoryRefinementsService,
    requireSender: (event) => {
      const inactive = () => new Error("Subagent settings need the active window.");
      if (!isMainWindow(event as IpcMainInvokeEvent)) throw inactive();
      rendererDocumentOwner(event as IpcMainInvokeEvent, inactive);
    },
  });
  registerSubagentWatchdogHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    service: getSubagentWatchdogService,
    requireSender: (event) => {
      const inactive = () => new Error("Watchdog settings need the active window.");
      if (!isMainWindow(event as IpcMainInvokeEvent)) throw inactive();
      rendererDocumentOwner(event as IpcMainInvokeEvent, inactive);
    },
  });
  registerApprovalRuleHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    page: approvalRulesPage(),
    onChange: (listener) => {
      const stops = [approvalRules.onChange(listener), toolApprovalRules.onChange(listener), toolApprovalRules.onBotChange(() => listener())];
      return () => { for (const stop of stops) stop(); };
    },
    broadcast: (channel, payload) => ipcMain.broadcast(channel, payload),
  });
  registerAnalyticsHandlers<IpcMainInvokeEvent>({
    owner: (event) => {
      const inactive = () => new Error("Usage data changes require the active application document.");
      if (!isMainWindow(event)) throw inactive();
      return rendererDocumentOwner(event, inactive);
    },
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    analytics: analyticsService(),
  });
  registerDictationHandlers();
  registerQuickChatHandlers({
    isMainWindow,
    navigateMainWindow: options?.navigateMainWindow,
  });
  registerScheduledTaskHandlers();
  // Bot routines are scheduled tasks owned by a Bot; they exist only where Bots do.
  if (hostPlatformCapabilities().bots) registerBotRoutineHandlers();
  // Bot computers are macOS VMs; only Apple silicon offers them, so Linux registers nothing.
  if (hostPlatformCapabilities().botComputers) registerBotComputerHandlers(botComputerHandlerDependencies());
  registerShortcutHandlers();
  registerTelegramHandlers();
  registerSubagentHandlers();
  registerAssistantLiveHandlers();
  registerAidenRemoteHandlers();
  registerAidenMcpHandlers<IpcMainInvokeEvent>({
    owner: (event) => {
      const inactive = () => new Error("Apps using Aiden can be changed only from the active Aiden window.");
      if (!isMainWindow(event)) throw inactive();
      return rendererDocumentOwner(event, inactive);
    },
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    service: {
      status: aidenMcpServerStatus,
      setEnabled: setAidenMcpServerEnabled,
      issueApp: issueAidenMcpApp,
      listApps: listAidenMcpApps,
      revokeApp: revokeAidenMcpApp,
      chatProvenance: aidenMcpChatProvenance,
    },
  });
  registerPeerHostHandlers();
  registerLocalRunIpc();
  if (hostPlatformCapabilities().bots) {
    registerBotHandlers();
    registerBotBubbleHandlers<IpcMainInvokeEvent>({
      // An overlay may close, open, move or bring back only its own heads.
      handle: guardBotBubbleOverlayHandlers<IpcMainInvokeEvent>(
        (channel, handler) => ipcMain.handle(channel, handler),
        botBubbleOverlayAccess(),
      ),
      isMainWindow,
      isBubbleOverlayEvent: isBotBubbleOverlayEvent,
      // Resolved per call: the service reads userData, which is final only once the app starts.
      service: {
        state: () => botBubbleService().state(),
        bubble: (botId, options) => botBubbleService().bubble(botId, options),
        close: (botId) => botBubbleService().close(botId),
        open: (botId, options) => botBubbleService().open(botId, options),
        move: (botId, placement) => botBubbleService().move(botId, placement),
        forgetRecent: (botId) => botBubbleService().forgetRecent(botId),
      },
      windows: botBubbleWindowPort,
      parseBotId,
    });
  }
  registerBtwHandlers();
  registerFollowThroughHandlers();
  registerGoalHandlers({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    loop: goalLoop,
    proposals: goalProposals,
    activeDocument: (event) => {
      rendererDocumentOwner(event as IpcMainInvokeEvent, () => new Error("Goal changes require the active application document."));
    },
    windowRounds: {
      report: (event, view) => {
        const owner = rendererDocumentOwner(event as IpcMainInvokeEvent, () => new Error("Only the active application document can show a chat."));
        reportGoalWindowView(
          {
            documentId: owner.documentId,
            send: (request) => owner.send("chats:goal-window-round", request),
            onGone: (listener) => owner.onInvalidated(listener),
          },
          view,
        );
      },
      start: (event, token, streamId) => startGoalWindowRound(chatGenerationOwner(event as IpcMainInvokeEvent), token, streamId),
      decline: (event, token) => {
        const owner = rendererDocumentOwner(event as IpcMainInvokeEvent, () => new Error("Only the active application document can decline a round."));
        declineGoalWindowRound(owner.documentId, token);
      },
    },
  });
  registerChildChatsHandlers();
  registerTtsHandlers();
  registerStorageHandlers();
  registerDeviceHandlers();
  registerCreateImagesIpc();
  registerDesignCanvasIpc();

  logger.info("handlers", "✓ IPC handlers registered");
}
