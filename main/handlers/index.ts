/**
 * Handler Registration
 *
 * Registers every IPC channel synchronously before startup IPC admission opens,
 * forwarding subsystem channels through memoized dynamic `import()` loaders on
 * first invocation so cold startup only evaluates core window/bootstrap code.
 */

import type { IpcMainInvokeEvent } from "electron";
import { configureTrustedIpcGuards, createTrustedIpc, ipcMain, logger } from "../platform.js";
import { analyticsService } from "../services/analytics/analytics-main.js";
import {
  hostPlatformCapabilities,
  type HostPlatformCapabilities,
} from "../services/host-platform-capabilities.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { createImagesEnabled } from "../services/studio/feature-flags.js";
import { registerAnalyticsHandlers } from "./analytics.js";
import {
  BOT_BUBBLE_IPC_GROUP,
  BOT_COMPUTER_IPC_GROUP,
  BOT_WORKSPACE_CHAT_IPC_GROUP,
  registerBotSurfaceLazyGroups,
} from "./bot-lazy-groups.js";
import {
  ACP_HARNESS_IPC_GROUP,
  AIDEN_REMOTE_IPC_GROUP,
  APP_BOOTSTRAP_IPC_GROUP,
  APP_CONTROL_IPC_GROUP,
  APP_PROPOSAL_IPC_GROUP,
  ATTACHMENT_IPC_GROUP,
  BTW_IPC_GROUP,
  CHAT_GENERATION_IPC_GROUP,
  CHAT_HISTORY_IPC_GROUP,
  CHAT_IMAGE_ACTION_IPC_GROUP,
  CHAT_READ_IPC_GROUP,
  CHILD_CHAT_IPC_GROUP,
  COMPUTER_USE_IPC_GROUP,
  DESIGN_WINDOW_IPC_GROUP,
  DICTATION_IPC_GROUP,
  FOLLOW_THROUGH_IPC_GROUP,
  FORM_FILL_IPC_GROUP,
  IMAGE_GENERATION_IPC_GROUP,
  LOCAL_VOICE_IPC_GROUP,
  PEER_HOSTS_READ_IPC_GROUP,
  PHASE2_IPC_GROUP,
  PR_LIST_READ_IPC_GROUP,
  PROFILE_IPC_GROUP,
  PROVIDER_IPC_GROUP,
  PULL_REQUEST_IPC_GROUP,
  QUICK_CHAT_IPC_GROUP,
  SETTINGS_READ_IPC_GROUP,
  SHORTCUT_IPC_GROUP,
  SKILLS_READ_IPC_GROUP,
  STORAGE_IPC_GROUP,
  TERMINAL_IPC_GROUP,
  TITLE_PROVIDER_IPC_GROUP,
  TRANSCRIPT_IMAGE_IPC_GROUP,
  USAGE_IPC_GROUP,
  WORKSPACE_IPC_GROUP,
  WORKSPACE_READ_IPC_GROUP,
} from "./core-lazy-groups.js";
import { bindTrustedIpcGroup, collectHandlersForGroup } from "./define-ipc-group.js";
import { registerDiagnosticHandlers } from "./diagnostics.js";
import {
  AIDEN_MCP_IPC_GROUP,
  ANALYTICS_IPC_GROUP,
  APPROVAL_RULE_IPC_GROUP,
  ASSISTANT_LIVE_IPC_GROUP,
  BROWSER_IPC_GROUP,
  CHAT_PENDING_ATTENTION_IPC_GROUP,
  CREATE_IMAGES_IPC_GROUP,
  DESIGN_CANVAS_IPC_GROUP,
  DEVICE_IPC_GROUP,
  DICTATION_HISTORY_IPC_GROUP,
  GOAL_IPC_GROUP,
  GOALS_READ_IPC_GROUP,
  HOOK_IPC_GROUP,
  LOCAL_RUN_IPC_GROUP,
  MCP_APP_IPC_GROUP,
  MCP_PROVENANCE_READ_IPC_GROUP,
  PEER_HOST_IPC_GROUP,
  SPENDING_IPC_GROUP,
  SUBAGENT_AGENT_IPC_GROUP,
  SUBAGENT_IPC_GROUP,
  SUBAGENT_MEMORY_REFINEMENT_IPC_GROUP,
  SUBAGENT_WATCHDOG_IPC_GROUP,
  TTS_IPC_GROUP,
  USAGE_LIMIT_IPC_GROUP,
  WORKSPACE_ARTIFACT_IPC_GROUP,
} from "./feature-lazy-groups.js";
import { registerLazyIpcGroup, type LazyIpcGroup } from "./lazy-ipc.js";
import { loadRemoteCompanionHandlerGroups } from "./remote-companion-groups.js";
import { SCHEDULED_TASK_IPC_GROUP } from "./scheduled-tasks-ipc-group.js";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { devicesEnabled } from "../services/devices/feature-flag.js";

let appHandlersPromise: Promise<typeof import("./app.js")> | null = null;
function loadAppHandlers(): Promise<typeof import("./app.js")> {
  appHandlersPromise ??= import("./app.js").catch((error: unknown) => {
    appHandlersPromise = null;
    throw error;
  });
  return appHandlersPromise;
}

export function registerLazyBrowserHandlers(): LazyIpcGroup {
  return registerLazyIpcGroup(BROWSER_IPC_GROUP, async () => {
    const { registerBrowserHandlers } = await import("./browser.js");
    return () => registerBrowserHandlers();
  });
}

export async function startDeferredHandlerBackgroundServices(): Promise<void> {
  const [{ initializeAdvisorRuntime }, { initializeForkSummaries }] = await Promise.all([
    import("../services/advisor-runtime-main.js"),
    import("../services/fork-summary-service-main.js"),
  ]);
  initializeAdvisorRuntime();
  initializeForkSummaries();
}

export function registerHandlers(
  isMainWindow: (event: IpcMainInvokeEvent) => boolean,
  options?: {
    navigateMainWindow?: (path: string) => Promise<void>;
    capabilities?: Pick<HostPlatformCapabilities, "bots" | "botComputers">;
    createImages?: boolean;
    loadTerminal?: () => Promise<unknown>;
    ensureBotBubblesStarted?: () => Promise<void>;
    ensureSchedulesStarted?: () => Promise<void>;
  },
): LazyIpcGroup[] {
  logger.info("handlers", "Registering IPC handlers...");
  const capabilities = options?.capabilities ?? hostPlatformCapabilities();
  const createImages = options?.createImages ?? createImagesEnabled();
  const groups: LazyIpcGroup[] = [];
  /** An IPC owner check: only the main window's current document may call; anything else throws `message`. */
  const mainWindowOwner = (message: string) => (event: IpcMainInvokeEvent) => {
    const inactive = () => new Error(message);
    if (!isMainWindow(event)) throw inactive();
    return rendererDocumentOwner(event, inactive);
  };

  // Wire centralized trusted IPC guards before any lazy group registers.
  // Secondary window guards resolve lazily through `peekLoadedSubsystem` so
  // cold launch never eagerly imports overlay, Quick Chat, or pill modules.
  configureTrustedIpcGuards({
    assertMainWindow: (event) => {
      mainWindowOwner("This action requires the active application window.")(event);
    },
    bubbleOverlay: {
      isOverlayEvent: (event) =>
        peekLoadedSubsystem("botBubblesWindow")?.botBubbleOverlayAccess().isOverlayEvent(event) ??
        false,
      isTrustedOverlayEvent: (event) =>
        peekLoadedSubsystem("botBubblesWindow")
          ?.botBubbleOverlayAccess()
          .isTrustedOverlayEvent(event) ?? false,
      bubbledBotIds: (event) =>
        peekLoadedSubsystem("botBubblesWindow")?.botBubbleOverlayAccess().bubbledBotIds(event) ??
        new Set(),
      approvalBotId: (waitId) => peekLoadedSubsystem("botApprovals")?.approvalBotId(waitId) ?? null,
    },
    isQuickChatEvent: (event) =>
      peekLoadedSubsystem("quickChatWindow")?.isCurrentQuickChatEvent(event) ?? false,
    isPillEvent: (event) => peekLoadedSubsystem("pillWindow")?.isCurrentPillEvent(event) ?? false,
  });

  const trustedIpc = createTrustedIpc();

  // Always registered (outside the lazy aiden-remote group) so always-mounted
  // renderer surfaces can skip Remote reads until Remote Access is loaded,
  // without loading the Remote runtime on a cold launch.
  trustedIpc.handle("remote:runtimeLoaded", {
    policy: "main-window",
    handle: () => peekLoadedSubsystem("aidenRemote") !== undefined,
  });

  trustedIpc.handle("app:getInfo", {
    policy: "main-or-bubble-overlay-or-quick-chat",
    handle: async () => {
      const { appHandlers } = await loadAppHandlers();
      return await appHandlers.getInfo();
    },
  });

  registerDiagnosticHandlers();
  bindTrustedIpcGroup(
    ANALYTICS_IPC_GROUP,
    trustedIpc,
    collectHandlersForGroup(ANALYTICS_IPC_GROUP, (handle) => {
      registerAnalyticsHandlers<IpcMainInvokeEvent>({
        owner: mainWindowOwner("Usage data changes require the active application document."),
        handle,
        analytics: analyticsService(),
      });
    }),
  );

  groups.push(
    registerLazyIpcGroup(APP_BOOTSTRAP_IPC_GROUP, async () => {
      const { registerAppBootstrapHandlers } = await import("./app-bootstrap.js");
      return () =>
        registerAppBootstrapHandlers({
          owner: mainWindowOwner(
            "Bootstrap state is unavailable outside the active application window.",
          ),
        });
    }),
    registerLazyIpcGroup(SETTINGS_READ_IPC_GROUP, async () => {
      const { registerSettingsReadHandlers } = await import("./settings-read.js");
      return () => registerSettingsReadHandlers();
    }),
    registerLazyIpcGroup(PROVIDER_IPC_GROUP, async () => {
      const { registerProviderHandlers } = await import("./providers.js");
      return () => registerProviderHandlers();
    }),
    registerLazyIpcGroup(APP_CONTROL_IPC_GROUP, async () => {
      const { registerAppControlHandlers } = await import("./app-controls.js");
      return () => registerAppControlHandlers();
    }),
    registerLazyIpcGroup(APP_PROPOSAL_IPC_GROUP, async () => {
      const { registerAppProposalHandlers } = await import("./app-proposals.js");
      return () =>
        registerAppProposalHandlers({
          owner: mainWindowOwner("App proposals require the active application window."),
        });
    }),
    registerLazyIpcGroup(ACP_HARNESS_IPC_GROUP, async () => {
      const { registerAcpHarnessHandlers } = await import("./acp-harnesses.js");
      return () => registerAcpHarnessHandlers();
    }),
    registerLazyIpcGroup(CHAT_READ_IPC_GROUP, async () => {
      const { registerChatReadHandlers } = await import("./chats-read.js");
      return () => registerChatReadHandlers();
    }),
    registerLazyIpcGroup(CHAT_HISTORY_IPC_GROUP, async () => {
      const { registerChatHistoryHandlers } = await import("./chats.js");
      return () => registerChatHistoryHandlers();
    }),
    registerLazyIpcGroup(DESIGN_WINDOW_IPC_GROUP, async () => {
      const { registerDesignWindowHandlers } = await import("./design-window.js");
      return () => registerDesignWindowHandlers();
    }),
    registerLazyIpcGroup(CHAT_PENDING_ATTENTION_IPC_GROUP, async () => {
      const { registerChatPendingAttentionIpc } = await import("./chat-pending-attention-main.js");
      return () => registerChatPendingAttentionIpc();
    }),
    registerLazyIpcGroup(CHAT_GENERATION_IPC_GROUP, async () => {
      const { registerChatGenerationHandlers } = await import("./chat.js");
      return () => registerChatGenerationHandlers();
    }),
    registerLazyIpcGroup(WORKSPACE_READ_IPC_GROUP, async () => {
      const { registerWorkspaceReadHandlers } = await import("./workspaces-read.js");
      return () => registerWorkspaceReadHandlers();
    }),
    registerLazyIpcGroup(WORKSPACE_IPC_GROUP, async () => {
      const { registerWorkspaceHandlers } = await import("./workspaces.js");
      return () => registerWorkspaceHandlers();
    }),
    registerLazyIpcGroup(PR_LIST_READ_IPC_GROUP, async () => {
      const { registerPrListReadHandlers } = await import("./pr-list-read.js");
      return () => registerPrListReadHandlers();
    }),
    registerLazyIpcGroup(PULL_REQUEST_IPC_GROUP, async () => {
      const { registerPullRequestHandlers } = await import("./pull-requests.js");
      return () => registerPullRequestHandlers();
    }),
    registerLazyIpcGroup(WORKSPACE_ARTIFACT_IPC_GROUP, async () => {
      const [
        { registerWorkspaceArtifactHandlers },
        {
          notifyWorkspaceArtifactsChanged,
          workspaceArtifactFiles,
          workspaceArtifactRunner,
          workspaceArtifactStore,
        },
        { workspaceEnvironmentApplicationService },
        { chatStore },
        { configStore },
      ] = await Promise.all([
        import("./workspace-artifacts.js"),
        import("../services/workspace-artifacts/main.js"),
        import("../services/workspace-environment-application-service-main.js"),
        import("../services/chat-store.js"),
        import("../services/config-store.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          WORKSPACE_ARTIFACT_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(WORKSPACE_ARTIFACT_IPC_GROUP, (handle) => {
            registerWorkspaceArtifactHandlers({
              handle,
              store: workspaceArtifactStore,
              workspaceExists: async (id) => Boolean(await configStore.getWorkspace(id)),
              notify: notifyWorkspaceArtifactsChanged,
              chatVisual: async (chatId, messageId, visualId) =>
                chatStore.readWithImageReferencesReadOnly(chatId, (chat) => {
                  if (!chat) return null;
                  const message = chat.messages.find(
                    (entry) => entry.id === messageId && entry.role === "assistant",
                  );
                  const visual = message?.uiVisuals?.find((entry) => entry.id === visualId);
                  return {
                    chat: {
                      workspaceId: chat.workspaceId,
                      botId: chat.botId,
                      owner: chat.owner,
                    },
                    visual: visual ? structuredClone(visual) : undefined,
                  };
                }),
              files: workspaceArtifactFiles,
              owner: (event) => {
                const owner = rendererDocumentOwner(
                  event as IpcMainInvokeEvent,
                  () => new Error("Artifacts need the active window."),
                );
                return `${owner.id}:${owner.documentId}`;
              },
              runner: workspaceArtifactRunner,
              runInWorkspace: (event, workspaceId, operation) =>
                workspaceEnvironmentApplicationService.run(
                  rendererDocumentOwner(
                    event as IpcMainInvokeEvent,
                    () => new Error("Artifacts need the active window."),
                  ),
                  workspaceId,
                  ({ folderPath, workspace }, signal) =>
                    operation({ folderPath, permission: workspace.permission }, signal),
                ),
            });
          }),
        );
    }),
    registerLazyIpcGroup(ATTACHMENT_IPC_GROUP, async () => {
      const { registerAttachmentHandlers } = await import("./attachments.js");
      return () => registerAttachmentHandlers();
    }),
    registerLazyIpcGroup(CHAT_IMAGE_ACTION_IPC_GROUP, async () => {
      const { registerChatImageActionHandlers } = await import("./chat-image-actions.js");
      return () => registerChatImageActionHandlers();
    }),
    registerLazyIpcGroup(TRANSCRIPT_IMAGE_IPC_GROUP, async () => {
      const [{ createTranscriptImageHandlers }, { fetchTranscriptImage }] = await Promise.all([
        import("./transcript-images.js"),
        import("../services/transcript-image-fetch.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          TRANSCRIPT_IMAGE_IPC_GROUP,
          createTrustedIpc(),
          createTranscriptImageHandlers({
            owner: (event) =>
              rendererDocumentOwner(
                event as IpcMainInvokeEvent,
                () => new Error("Image loading requires the active application window."),
              ),
            fetch: fetchTranscriptImage,
          }),
        );
    }),
    registerLazyIpcGroup(SKILLS_READ_IPC_GROUP, async () => {
      const { registerSkillsReadHandlers } = await import("./skills-read.js");
      return () => registerSkillsReadHandlers();
    }),
    registerLazyIpcGroup(PHASE2_IPC_GROUP, async () => {
      const { registerPhase2Handlers } = await import("./phase2.js");
      return () => registerPhase2Handlers();
    }),
    registerLazyIpcGroup(LOCAL_VOICE_IPC_GROUP, async () => {
      const { registerLocalVoiceHandlers } = await import("./local-voice.js");
      return () => registerLocalVoiceHandlers();
    }),
    registerLazyIpcGroup(TERMINAL_IPC_GROUP, async () => {
      const [{ registerTerminalHandlers }] = await Promise.all([
        import("./terminal.js"),
        options?.loadTerminal?.(),
      ]);
      return () => registerTerminalHandlers();
    }),
    registerLazyIpcGroup(TITLE_PROVIDER_IPC_GROUP, async () => {
      const { registerTitleProviderHandlers } = await import("./title-providers.js");
      return () => registerTitleProviderHandlers();
    }),
    registerLazyIpcGroup(MCP_APP_IPC_GROUP, async () => {
      const { registerMcpAppHandlers } = await import("./mcp-apps.js");
      return () => registerMcpAppHandlers();
    }),
    registerLazyIpcGroup(USAGE_IPC_GROUP, async () => {
      const { registerUsageHandlers } = await import("./usage.js");
      return () => registerUsageHandlers();
    }),
    registerLazyIpcGroup(PROFILE_IPC_GROUP, async () => {
      const { registerProfileHandlers } = await import("./profile.js");
      return () => registerProfileHandlers();
    }),
    registerLazyIpcGroup(COMPUTER_USE_IPC_GROUP, async () => {
      const { registerComputerUseHandlers } = await import("./computer-use.js");
      return () => registerComputerUseHandlers();
    }),
    registerLazyIpcGroup(FORM_FILL_IPC_GROUP, async () => {
      const { registerFormFillHandlers } = await import("./form-fill.js");
      return () => registerFormFillHandlers();
    }),
    registerLazyIpcGroup(IMAGE_GENERATION_IPC_GROUP, async () => {
      const { registerImageGenerationHandlers } = await import("./image-generation.js");
      return () => registerImageGenerationHandlers();
    }),
    registerLazyIpcGroup(USAGE_LIMIT_IPC_GROUP, async () => {
      const [{ registerUsageLimitHandlers }, { usageLimits }] = await Promise.all([
        import("./usage-limits.js"),
        import("../services/usage-limit-main.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          USAGE_LIMIT_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(USAGE_LIMIT_IPC_GROUP, (handle) => {
            registerUsageLimitHandlers({
              handle,
              limits: usageLimits,
            });
          }),
        );
    }),
    registerLazyIpcGroup(SPENDING_IPC_GROUP, async () => {
      const [{ registerSpendingHandlers }, { spending }] = await Promise.all([
        import("./spending.js"),
        import("../services/spending-main.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          SPENDING_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(SPENDING_IPC_GROUP, (handle) => {
            registerSpendingHandlers({
              handle,
              spending,
            });
          }),
        );
    }),
    registerLazyIpcGroup(HOOK_IPC_GROUP, async () => {
      const [{ registerHookHandlers }, { getHookService }, { workspaceApplicationService }] =
        await Promise.all([
          import("./hooks.js"),
          import("../services/hooks/hook-service-main.js"),
          import("../services/workspace-application-service-main.js"),
        ]);
      return () =>
        bindTrustedIpcGroup(
          HOOK_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(HOOK_IPC_GROUP, (handle) => {
            registerHookHandlers({
              handle,
              service: getHookService,
              workspaces: async () =>
                (await workspaceApplicationService.list()).flatMap((workspace) =>
                  workspace.folderPath && !workspace.noWorkspace
                    ? [
                        {
                          workspaceRoot: workspace.folderPath,
                          name: workspace.name,
                        },
                      ]
                    : [],
                ),
              // `initializeHookService` subscribes and broadcasts eagerly at startup so
              // agent hook proposals reach the renderer even before Settings → Hooks opens.
              requireSender: (event) => {
                mainWindowOwner("Hooks settings need the active window.")(
                  event as IpcMainInvokeEvent,
                );
              },
            });
          }),
        );
    }),
    registerLazyIpcGroup(APPROVAL_RULE_IPC_GROUP, async () => {
      const [
        { registerApprovalRuleHandlers },
        { approvalRulesPage },
        { approvalRules },
        { toolApprovalRules },
      ] = await Promise.all([
        import("./approval-rules.js"),
        import("../services/approval-rules/rules-page-main.js"),
        import("../services/approval-rules/store-main.js"),
        import("../services/tool-approval-rules-main.js"),
      ]);
      return () => {
        bindTrustedIpcGroup(
          APPROVAL_RULE_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(APPROVAL_RULE_IPC_GROUP, (handle) => {
            registerApprovalRuleHandlers({
              handle,
              page: approvalRulesPage(),
              onChange: (listener) => {
                const stops = [
                  approvalRules.onChange(listener),
                  toolApprovalRules.onChange(listener),
                  toolApprovalRules.onBotChange(() => listener()),
                ];
                return () => {
                  for (const stop of stops) stop();
                };
              },
              broadcast: (channel, payload) => ipcMain.broadcast(channel, payload),
            });
          }),
        );
      };
    }),
    registerLazyIpcGroup(DICTATION_IPC_GROUP, async () => {
      const { registerDictationHandlers } = await import("./dictation.js");
      return () => registerDictationHandlers();
    }),
    registerLazyIpcGroup(DICTATION_HISTORY_IPC_GROUP, async () => {
      const [
        { registerDictationHistoryHandlers },
        { dictationHistory, retryDictationHistoryEntry },
      ] = await Promise.all([
        import("./dictation-history.js"),
        import("../services/dictation-history.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          DICTATION_HISTORY_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(DICTATION_HISTORY_IPC_GROUP, (handle) => {
            registerDictationHistoryHandlers<IpcMainInvokeEvent>({
              handle,
              requireMainWindow: mainWindowOwner("Dictation history needs the active window."),
              store: dictationHistory,
              retry: retryDictationHistoryEntry,
            });
          }),
        );
    }),
    registerLazyIpcGroup(QUICK_CHAT_IPC_GROUP, async () => {
      const { registerQuickChatHandlers } = await import("./quick-chat.js");
      return () =>
        registerQuickChatHandlers({
          isMainWindow,
          navigateMainWindow: options?.navigateMainWindow,
        });
    }),
    registerLazyIpcGroup(SCHEDULED_TASK_IPC_GROUP, async () => {
      const [{ registerScheduledTaskHandlers }] = await Promise.all([
        import("./scheduled-tasks.js"),
        options?.ensureSchedulesStarted?.(),
      ]);
      return () => registerScheduledTaskHandlers();
    }),
    registerLazyIpcGroup(SHORTCUT_IPC_GROUP, async () => {
      const { registerShortcutHandlers } = await import("./shortcuts.js");
      return () => registerShortcutHandlers();
    }),
    registerLazyIpcGroup(SUBAGENT_IPC_GROUP, async () => {
      const [{ registerSubagentHandlers }, { ensureBackgroundSubagentReady }] = await Promise.all([
        import("./subagents.js"),
        import("../services/subagents/background-subagent-main.js"),
      ]);
      await ensureBackgroundSubagentReady();
      return () => registerSubagentHandlers();
    }),
    registerLazyIpcGroup(SUBAGENT_AGENT_IPC_GROUP, async () => {
      const [{ registerSubagentAgentHandlers }, { getSubagentAgentsService }] = await Promise.all([
        import("./subagent-agents.js"),
        import("../services/subagents/subagent-agents-service-main.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          SUBAGENT_AGENT_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(SUBAGENT_AGENT_IPC_GROUP, (handle) => {
            registerSubagentAgentHandlers({
              handle,
              service: getSubagentAgentsService,
              requireSender: (event) => {
                const inactive = () => new Error("Subagent settings need the active window.");
                if (!isMainWindow(event as IpcMainInvokeEvent)) throw inactive();
                rendererDocumentOwner(event as IpcMainInvokeEvent, inactive);
              },
            });
          }),
        );
    }),
    registerLazyIpcGroup(SUBAGENT_MEMORY_REFINEMENT_IPC_GROUP, async () => {
      const [
        { registerSubagentMemoryRefinementHandlers },
        { getSubagentMemoryRefinementsService },
      ] = await Promise.all([
        import("./subagent-memory-refinements.js"),
        import("../services/subagents/subagent-memory-refinements-main.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          SUBAGENT_MEMORY_REFINEMENT_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(SUBAGENT_MEMORY_REFINEMENT_IPC_GROUP, (handle) => {
            registerSubagentMemoryRefinementHandlers({
              handle,
              service: getSubagentMemoryRefinementsService,
              requireSender: (event) => {
                const inactive = () => new Error("Subagent settings need the active window.");
                if (!isMainWindow(event as IpcMainInvokeEvent)) throw inactive();
                rendererDocumentOwner(event as IpcMainInvokeEvent, inactive);
              },
            });
          }),
        );
    }),
    registerLazyIpcGroup(SUBAGENT_WATCHDOG_IPC_GROUP, async () => {
      const [{ registerSubagentWatchdogHandlers }, { getSubagentWatchdogService }] =
        await Promise.all([
          import("./subagent-watchdog.js"),
          import("../services/subagents/watchdog/subagent-watchdog-service-main.js"),
        ]);
      return () =>
        bindTrustedIpcGroup(
          SUBAGENT_WATCHDOG_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(SUBAGENT_WATCHDOG_IPC_GROUP, (handle) => {
            registerSubagentWatchdogHandlers({
              handle,
              service: getSubagentWatchdogService,
              requireSender: (event) => {
                const inactive = () => new Error("Watchdog settings need the active window.");
                if (!isMainWindow(event as IpcMainInvokeEvent)) throw inactive();
                rendererDocumentOwner(event as IpcMainInvokeEvent, inactive);
              },
            });
          }),
        );
    }),
    registerLazyIpcGroup(ASSISTANT_LIVE_IPC_GROUP, async () => {
      const { registerAssistantLiveHandlers } = await import("./assistant-live.js");
      return () => registerAssistantLiveHandlers();
    }),
    registerLazyIpcGroup(AIDEN_REMOTE_IPC_GROUP, async () => {
      const { registerAidenRemoteHandlers } = await import("./aiden-remote.js");
      return () =>
        registerAidenRemoteHandlers({
          beforeEnable: () =>
            loadRemoteCompanionHandlerGroups(groups, {
              devicesEnabled: devicesEnabled(),
            }),
        });
    }),
    registerLazyIpcGroup(MCP_PROVENANCE_READ_IPC_GROUP, async () => {
      const [{ registerMcpProvenanceReadHandlers }, { aidenMcpChatProvenance }] = await Promise.all(
        [import("./mcp-provenance-read.js"), import("../services/aiden-mcp-provenance-main.js")],
      );
      return () =>
        bindTrustedIpcGroup(
          MCP_PROVENANCE_READ_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(MCP_PROVENANCE_READ_IPC_GROUP, (handle) => {
            registerMcpProvenanceReadHandlers<IpcMainInvokeEvent>({
              owner: mainWindowOwner(
                "Apps using Aiden can be changed only from the active Aiden window.",
              ),
              handle,
              chatProvenance: aidenMcpChatProvenance,
            });
          }),
        );
    }),
    registerLazyIpcGroup(AIDEN_MCP_IPC_GROUP, async () => {
      const [
        { registerAidenMcpHandlers },
        {
          aidenMcpServerStatus,
          issueAidenMcpApp,
          listAidenMcpApps,
          revokeAidenMcpApp,
          setAidenMcpServerEnabled,
        },
      ] = await Promise.all([
        import("./aiden-mcp.js"),
        import("../services/aiden-remote-service-main.js"),
      ]);
      return () =>
        bindTrustedIpcGroup(
          AIDEN_MCP_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(AIDEN_MCP_IPC_GROUP, (handle) => {
            registerAidenMcpHandlers<IpcMainInvokeEvent>({
              owner: mainWindowOwner(
                "Apps using Aiden can be changed only from the active Aiden window.",
              ),
              handle,
              service: {
                status: aidenMcpServerStatus,
                setEnabled: setAidenMcpServerEnabled,
                issueApp: issueAidenMcpApp,
                listApps: listAidenMcpApps,
                revokeApp: revokeAidenMcpApp,
              },
            });
          }),
        );
    }),
    registerLazyIpcGroup(PEER_HOSTS_READ_IPC_GROUP, async () => {
      const { registerPeerHostsReadHandlers } = await import("./peer-hosts-read.js");
      return () => registerPeerHostsReadHandlers();
    }),
    registerLazyIpcGroup(PEER_HOST_IPC_GROUP, async () => {
      const { registerPeerHostHandlers } = await import("./peer-hosts.js");
      return () => registerPeerHostHandlers();
    }),
    registerLazyIpcGroup(LOCAL_RUN_IPC_GROUP, async () => {
      const { registerLocalRunIpc } = await import("./local-runs-main.js");
      return () => registerLocalRunIpc();
    }),
  );

  const ensureBotsStarted = async (): Promise<void> => {
    if (!capabilities.bots) return;
    const { ensureBotApplicationStarted } =
      await import("../services/bot-application-service-main.js");
    await ensureBotApplicationStarted();
  };

  groups.push(
    ...registerBotSurfaceLazyGroups<IpcMainInvokeEvent>({
      capabilities,
      registerGroup: registerLazyIpcGroup,
      botRoutines: async () => {
        const [{ registerBotRoutineHandlers }] = await Promise.all([
          import("./bot-routines.js"),
          ensureBotsStarted(),
        ]);
        return () => registerBotRoutineHandlers();
      },
      botRead: async () => {
        const { registerBotReadHandlers } = await import("./bots-read.js");
        return () => registerBotReadHandlers();
      },
      bots: async () => {
        const [{ registerBotHandlers }] = await Promise.all([
          import("./bots.js"),
          ensureBotsStarted(),
        ]);
        return () => registerBotHandlers();
      },
      botBubbles: async () => {
        const [
          { createBotBubbleHandlers },
          { parseBotId },
          { botBubbleService },
          { botBubbleOverlayAccess, botBubbleWindowPort },
        ] = await Promise.all([
          import("./bot-bubbles.js"),
          import("./bot-params.js"),
          import("../services/bot-bubbles/bot-bubbles-main.js"),
          import("../windows/bot-bubbles-window.js"),
          ensureBotsStarted(),
          options?.ensureBotBubblesStarted?.(),
        ]);
        return () =>
          bindTrustedIpcGroup(
            BOT_BUBBLE_IPC_GROUP,
            createTrustedIpc({ bubbleOverlay: botBubbleOverlayAccess() }),
            createBotBubbleHandlers<IpcMainInvokeEvent>({
              // Resolved per call: the service reads userData, which is final only once the app starts.
              service: {
                state: () => botBubbleService().state(),
                bubble: (botId, bubbleOptions) => botBubbleService().bubble(botId, bubbleOptions),
                close: (botId) => botBubbleService().close(botId),
                open: (botId, bubbleOptions) => botBubbleService().open(botId, bubbleOptions),
                move: (botId, placement) => botBubbleService().move(botId, placement),
                forgetRecent: (botId) => botBubbleService().forgetRecent(botId),
              },
              windows: botBubbleWindowPort,
              parseBotId,
            }),
          );
      },
      botComputers: async () => {
        const [{ createBotComputerHandlers }, { botComputerHandlerPorts }] = await Promise.all([
          import("./bot-computers.js"),
          import("../services/bot-computers/bot-computers-main.js"),
          ensureBotsStarted(),
        ]);
        return () =>
          bindTrustedIpcGroup(
            BOT_COMPUTER_IPC_GROUP,
            createTrustedIpc(),
            createBotComputerHandlers(botComputerHandlerPorts()),
          );
      },
    }),
  );

  groups.push(
    registerLazyIpcGroup(BTW_IPC_GROUP, async () => {
      const { registerBtwHandlers } = await import("./btw.js");
      return () => registerBtwHandlers();
    }),
    registerLazyIpcGroup(FOLLOW_THROUGH_IPC_GROUP, async () => {
      const { registerFollowThroughHandlers } = await import("./follow-through.js");
      return () => registerFollowThroughHandlers();
    }),
    registerLazyIpcGroup(GOALS_READ_IPC_GROUP, async () => {
      const { registerGoalReadHandlers } = await import("./goals-read.js");
      return () => registerGoalReadHandlers();
    }),
    registerLazyIpcGroup(GOAL_IPC_GROUP, async () => {
      const [
        { registerGoalHandlers },
        {
          declineGoalWindowRound,
          goalLoop,
          goalProposals,
          reportGoalWindowView,
          startGoalLoop,
          startGoalWindowRound,
        },
        { chatGenerationOwner },
      ] = await Promise.all([
        import("./goals.js"),
        import("../services/goal/goal-main.js"),
        import("../services/chat-generation-owner.js"),
      ]);
      return () => {
        startGoalLoop();
        bindTrustedIpcGroup(
          GOAL_IPC_GROUP,
          createTrustedIpc(),
          collectHandlersForGroup(GOAL_IPC_GROUP, (handle) => {
            registerGoalHandlers({
              handle,
              loop: goalLoop,
              proposals: goalProposals,
              includeReadHandlers: false,
              activeDocument: (event) => {
                rendererDocumentOwner(
                  event as IpcMainInvokeEvent,
                  () => new Error("Goal changes require the active application document."),
                );
              },
              windowRounds: {
                report: (event, view) => {
                  const owner = rendererDocumentOwner(
                    event as IpcMainInvokeEvent,
                    () => new Error("Only the active application document can show a chat."),
                  );
                  reportGoalWindowView(
                    {
                      documentId: owner.documentId,
                      send: (request) => owner.send("chats:goal-window-round", request),
                      onGone: (listener) => owner.onInvalidated(listener),
                    },
                    view,
                  );
                },
                start: (event, token, streamId) =>
                  startGoalWindowRound(
                    chatGenerationOwner(event as IpcMainInvokeEvent),
                    token,
                    streamId,
                  ),
                decline: (event, token) => {
                  const owner = rendererDocumentOwner(
                    event as IpcMainInvokeEvent,
                    () => new Error("Only the active application document can decline a round."),
                  );
                  declineGoalWindowRound(owner.documentId, token);
                },
              },
            });
          }),
        );
      };
    }),
    registerLazyIpcGroup(CHILD_CHAT_IPC_GROUP, async () => {
      const { registerChildChatsHandlers } = await import("./child-chats.js");
      return () => registerChildChatsHandlers();
    }),
    registerLazyIpcGroup(BOT_WORKSPACE_CHAT_IPC_GROUP, async () => {
      const { registerBotWorkspaceChatsHandlers } = await import("./bot-workspace-chats.js");
      return () => registerBotWorkspaceChatsHandlers();
    }),
    registerLazyIpcGroup(TTS_IPC_GROUP, async () => {
      const { registerTtsHandlers } = await import("./tts.js");
      return () => registerTtsHandlers();
    }),
    registerLazyIpcGroup(STORAGE_IPC_GROUP, async () => {
      const { registerStorageHandlers } = await import("./storage.js");
      return () => registerStorageHandlers();
    }),
    registerLazyIpcGroup(DEVICE_IPC_GROUP, async () => {
      const { registerDeviceHandlers } = await import("./devices.js");
      return () => registerDeviceHandlers();
    }),
    registerLazyIpcGroup(DESIGN_CANVAS_IPC_GROUP, async () => {
      const { registerDesignCanvasIpc } = await import("./design-canvas-main.js");
      return () => registerDesignCanvasIpc();
    }),
  );

  if (createImages) {
    groups.push(
      registerLazyIpcGroup(CREATE_IMAGES_IPC_GROUP, async () => {
        const { registerCreateImagesIpc } = await import("./create-images/index.js");
        return () => registerCreateImagesIpc();
      }),
    );
  }

  logger.info("handlers", "✓ IPC handlers registered");
  return groups;
}
