import {
  createChatDraft,
  discardChatDraft,
  findReusableChatDraft,
  requestChatDraftComposerFocus,
  setChatDraftGitMode,
  updateChatDraftWorktree,
  type ChatDraftGitMode,
  type ChatDraftWorktree,
} from "../lib/chat-draft";
import { readChatDraftGitMemory, seedDraftWorktreeFromGitInfo } from "../lib/chat-draft-git-memory";
import type { Workspace } from "../lib/types";
import { Outlet, useNavigate, useRouter, useRouterState } from "@tanstack/react-router";
import { historyNavigationAvailability } from "../lib/history-navigation";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { aidenRemoteApi } from "../lib/ipc-remote";
import { appControlsApi } from "../lib/ipc-settings";
import * as React from "react";
import {
  appApi,
  chatsApi,
  claimChatHandoff,
  localRunsApi,
  onNotification,
  quickChatApi,
  settingsApi,
  workspacesApi,
} from "../lib/ipc";
import { parseSettingsSection, settingsLocation } from "../lib/settings-section";
import { isSafeSubagentIdentifier } from "../shared/subagent-runs";
import { DEEP_LINK_CHAT_NOT_FOUND_PATH } from "../shared/deep-link";
import { consumePendingChatHandoff, notifyPendingChatHandoff } from "../lib/chat-handoff-bridge";
import { seedComposerAttachments } from "../lib/composer-draft-store";
import type { Attachment } from "../lib/types";
import {
  mirrorNewChatModelToHost,
  persistModelSelection,
  subscribeHostNewChatModel,
} from "../lib/use-model-selection";
import { useTheme } from "../lib/use-theme";
import { useActiveWorkspace, WorkspaceProvider } from "../lib/workspace-context";
import {
  WorkspaceTerminalProvider,
  useWorkspaceTerminal,
} from "../components/workspace-terminal-provider";
import {
  EnvironmentPanelProvider,
  useEnvironmentActions,
  useEnvironmentDockInset,
  useEnvironmentGuards,
} from "../components/environment-panel";
import { toast } from "../components/ui-toast";
import { RoutedBotPanelProvider, useBotPanelActions } from "./bots/bot-panel-context";
import {
  botChatPath,
  botChatRouteBotId,
  botListLocation,
  environmentToggleTarget,
  isBotsPath,
} from "../lib/bot-routes";
import { LIVE_LAUNCH_IDLE, liveLauncher } from "../lib/live-launcher";
import { liveSessionBus } from "../lib/live-session-bus";
import {
  isLocalChatActive,
  queryKeys,
  refreshLocalChatWindow,
  upsertCreatedWorkspaceInCache,
  useSettings,
} from "../lib/queries";
import { LOCAL_CHAT_MAX_WINDOW_MESSAGES, LOCAL_CHAT_WINDOW_PAGE_SIZE } from "../lib/chat-window";
import { subscribeGitQuerySync } from "../lib/git-query-sync";
import { subscribeWorkspaceFilesSync } from "../lib/workspace-files-sync";
import {
  consumeRendererLifecycleUnloadApproval,
  rendererLifecycleGuarded,
} from "../lib/lifecycle-guard";
import {
  CommandSystemProvider,
  useCommandActions,
  useCommandHandler,
  useCommandPalette,
} from "../lib/command-system";
import { NewChatActionsProvider, type NewChatActions } from "../lib/new-chat-actions";
import {
  chatIdFromPath,
  draftWorkspaceMenu,
  requestDraftWorkspaceMenu,
} from "../lib/draft-workspace-menu";
import { KeyboardRegions } from "../components/keyboard-regions";
import {
  openWorkspaceSettings,
  subscribeWorkspaceSettingsOpen,
  type OpenWorkspaceSettingsRequest,
} from "../lib/workspace-settings-dialog-state";
import { workspaceHasOwnSettings } from "../lib/workspace-settings-view";
import { OnboardingGate, waitForOnboardingActiveCheck } from "../components/onboarding-gate";
import { botBubblesApi, useBotBubbles } from "../lib/bot-bubbles-api";
import { isBotBubbled } from "../shared/bot-bubbles";
import { botChatSourceRect, bubbleBot } from "./bots/bot-menu";
import { workspaceCommandVisibility } from "../lib/command-system-core";
import { useAppCapabilities } from "../lib/app-capabilities";
import { useDesignModeBroadcasts } from "../lib/design-mode";
import {
  captureDetachedLifecycleChat,
  clearInactiveDetachedLifecycleChat,
  type DetachedLifecycleChatReconciliation,
  pendingDetachedLifecycleChats,
  preferLatestTerminalChat,
  reconcileChatReadUntilAuthoritative,
  releaseSettledDetachedLifecycleStreams,
  subscribeChatReadReconciliations,
  subscribeChatSettlements,
  subscribeDetachedTerminalChats,
} from "../lib/chat-terminal-sync";
import { parseChatActivitySnapshot } from "../shared/chat-activity";
import { applyChatTurnSettlement } from "../lib/chat-settlement";
import { isChatCacheDeleted } from "../lib/chat-deletion-cache";
import type { Chat } from "../lib/types";
import { useAppendReconciliationRequired } from "../lib/append-reconciliation";
import { useBotNotificationsSync } from "../lib/bot-notifications-sync";
import { useInboxDockBadgeSync } from "../lib/use-sidebar-view";
import { subscribeLateReturnedGuidance } from "../lib/composer-draft-store";
import { onAssistantAutomationComposerRequested } from "../lib/assistant-dock";
import { WindowControls } from "../components/window-controls";
import { SubagentModelCatalogProvider } from "../lib/subagent-model-name";

export function RootView() {
  useTheme();
  return (
    <WorkspaceProvider>
      <WorkspaceTerminalProvider>
        <SubagentModelCatalogProvider>
          <EnvironmentPanelProvider>
            <RoutedBotPanelProvider>
              <CommandSystemProvider>
                <RootContent />
              </CommandSystemProvider>
            </RoutedBotPanelProvider>
          </EnvironmentPanelProvider>
        </SubagentModelCatalogProvider>
      </WorkspaceTerminalProvider>
    </WorkspaceProvider>
  );
}

function DockedAssistantDock() {
  const dockRightInset = useEnvironmentDockInset();
  return <AssistantDock rightInset={dockRightInset} />;
}

function RootContent() {
  const navigate = useNavigate();
  const router = useRouter();
  const queryClient = useQueryClient();
  const environmentGuards = useEnvironmentGuards();
  const environmentPanel = useEnvironmentActions();
  const botPanel = useBotPanelActions();
  const terminal = useWorkspaceTerminal();
  const capabilities = useAppCapabilities();
  const { activeId, select: selectWorkspace } = useActiveWorkspace();
  const { openMode } = useCommandActions();
  const appendReconciliationRequired = useAppendReconciliationRequired();
  useDesignModeBroadcasts();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const workspaceCommands = workspaceCommandVisibility(pathname);
  const navigationBlockedReason = environmentGuards.gitOperationBusy
    ? "Wait for the current Git operation to finish before leaving the chat."
    : environmentGuards.editorState.saving
      ? "Wait for the open file to finish saving before leaving the chat."
      : environmentGuards.editorState.dirty
        ? "Save or discard the open file's edits before leaving the chat."
        : null;
  React.useEffect(() => {
    if (!appendReconciliationRequired) return;
    toast.error("Message save status is unknown. Reload Aiden before creating or sending again.", {
      id: "append-reconciliation-required",
      duration: Infinity,
    });
  }, [appendReconciliationRequired]);
  const reconcileChatCacheAfterIdle = React.useCallback(
    async (chatId: string) => {
      const chatKey = queryKeys.chat(chatId);
      const outcome = await reconcileChatReadUntilAuthoritative({
        isDeleted: () => isChatCacheDeleted(chatId),
        waitUntilIdle: () => chatsApi.waitUntilIdle(chatId),
        refreshChat: async () => {
          await queryClient.cancelQueries({ queryKey: chatKey, exact: true });
          if (isChatCacheDeleted(chatId)) return;
          // Force the exact transcript read even if navigation made its query
          // inactive while the old renderer was draining. A later revisit must
          // never observe the provisional cache entry, while an active paged
          // window preserves its loaded history instead of collapsing to 50.
          await refreshLocalChatWindow(queryClient, chatId);
        },
        refreshChatList: async () => {
          await queryClient.invalidateQueries({
            queryKey: queryKeys.chats,
          });
        },
      });
      if (outcome === "failed" && !isChatCacheDeleted(chatId)) {
        // The read kept failing, so stop polling and drop the provisional
        // transcript. An open pane reloads it and shows its "couldn't be
        // loaded / Try again" state; a later visit reads it afresh.
        await queryClient.resetQueries({ queryKey: chatKey, exact: true }).catch(() => undefined);
      }
    },
    [queryClient],
  );
  const reconcileDetachedLifecycleChat = React.useCallback(
    (owner: { chatId: string; workspaceId: string } | DetachedLifecycleChatReconciliation) => {
      const captured = "streamIds" in owner ? owner : captureDetachedLifecycleChat(owner);
      return (async () => {
        try {
          await reconcileChatCacheAfterIdle(owner.chatId);
          const snapshot = parseChatActivitySnapshot(
            await chatsApi.activitySnapshot(),
            new Set([owner.chatId]),
          );
          if (!snapshot || !captured) return;
          clearInactiveDetachedLifecycleChat(captured, new Set(snapshot.activeChatIds));
        } catch {
          // Failure is not proof of settlement. Retained activity events retry it.
        }
      })();
    },
    [reconcileChatCacheAfterIdle],
  );

  useCommandHandler(
    "terminal.toggle",
    () => {
      // The header leaves Terminal out while it can't open, so the shortcut says why.
      if (!terminal.canOpen && !terminal.open) {
        toast.info(terminal.unavailableReason ?? "The terminal isn't available here.");
        return;
      }
      terminal.toggle();
    },
    workspaceCommands.terminal,
  );
  useCommandHandler(
    "environment.toggle",
    () => {
      // In a Bot chat the shortcut is the Bot panel's; the workspace panel stays as it is.
      const target = environmentToggleTarget(pathname);
      if (target === "bot-panel") {
        botPanel.toggle();
        return;
      }
      if (target === "none") return;
      if (environmentGuards.gitOperationBusy) {
        toast.info("Wait for the current Git operation to finish before changing panels.");
        return;
      }
      environmentPanel.toggleTools();
    },
    workspaceCommands.environment,
  );
  useCommandHandler(
    "quick-view.toggle",
    () => {
      // Quick View is suppressed on Bots pages; toggling it there would change hidden state.
      if (isBotsPath(pathname)) return;
      if (environmentGuards.gitOperationBusy) {
        toast.info("Wait for the current Git operation to finish before changing panels.");
        return;
      }
      environmentPanel.toggleQuickView();
    },
    workspaceCommands.environment,
  );
  useCommandHandler("settings.open", () => {
    if (navigationBlockedReason) {
      toast.info(navigationBlockedReason);
      return;
    }
    // Already in Settings: stay on the page that's open rather than stack a second entry.
    if (router.state.location.pathname === "/settings") return;
    void navigate({ to: "/settings" });
  });
  const openStudio = React.useCallback(
    (to: "/images") => {
      if (navigationBlockedReason) {
        toast.info(navigationBlockedReason);
        return;
      }
      void navigate({ to });
    },
    [navigate, navigationBlockedReason],
  );
  useCommandHandler("images.open", () => openStudio("/images"), capabilities.createImages);
  const goTo = React.useCallback(
    (to: "/bots" | "/scheduled" | "/profile") => {
      if (navigationBlockedReason) {
        toast.info(navigationBlockedReason);
        return;
      }
      void navigate(to === "/bots" ? botListLocation() : { to });
    },
    [navigate, navigationBlockedReason],
  );
  useCommandHandler("bots.open", () => goTo("/bots"), capabilities.bots);
  useCommandHandler("scheduled.open", () => goTo("/scheduled"));
  useCommandHandler("profile.open", () => goTo("/profile"));
  useCommandHandler("quickChat.toggle", () => {
    void quickChatApi.toggle();
  });
  // ⌘[ and ⌘] walk the same in-app history as the title bar's arrows.
  const historyEntryIndex = useRouterState({
    select: (state) => (state.location.state as { __TSR_index?: number }).__TSR_index,
  });
  const { canGoBack, canGoForward } = historyNavigationAvailability(
    historyEntryIndex,
    router.history.length,
  );
  const traverseHistory = (go: () => void) => {
    if (navigationBlockedReason) {
      toast.info(navigationBlockedReason);
      return;
    }
    go();
  };
  useCommandHandler("navigate.back", () => traverseHistory(() => router.history.back()), canGoBack);
  useCommandHandler(
    "navigate.forward",
    () => traverseHistory(() => router.history.forward()),
    canGoForward,
  );
  const { agentBusy: environmentAgentBusy, cancelAgent: cancelEnvironmentAgent } =
    environmentGuards;
  // Every new-chat entry point lands here: an empty draft already open in the
  // workspace is reused and focused; otherwise a fresh draft opens there.
  const openNewChatIn = React.useCallback(
    async (
      workspaceId: string,
      initialText?: string,
      options: {
        gitMode?: ChatDraftGitMode;
        worktree?: ChatDraftWorktree;
        attachments?: readonly Attachment[];
        ephemeral?: boolean;
      } = {},
    ): Promise<string | undefined> => {
      if (appendReconciliationRequired) {
        toast.error("Reload Aiden before creating another chat.");
        return undefined;
      }
      if (navigationBlockedReason) {
        toast.info(navigationBlockedReason);
        return undefined;
      }
      const hasAttachments = Boolean(options.attachments && options.attachments.length > 0);
      const reusable =
        initialText || hasAttachments || options.ephemeral
          ? undefined
          : findReusableChatDraft(workspaceId);
      if (workspaceId !== activeId && environmentAgentBusy) {
        cancelEnvironmentAgent?.();
      }
      const chat =
        reusable?.chat ??
        createChatDraft(workspaceId, undefined, initialText, {
          ...(options.gitMode ? { gitMode: options.gitMode } : {}),
          ...(options.worktree ? { worktree: options.worktree } : {}),
          ...(options.ephemeral ? { ephemeral: true } : {}),
        }).chat;
      if (reusable && options.gitMode) {
        setChatDraftGitMode(reusable.chat.id, options.gitMode);
        if (options.worktree && !reusable.worktree?.baseRef) {
          updateChatDraftWorktree(reusable.chat.id, options.worktree);
        }
      }
      if (hasAttachments && options.attachments) {
        seedComposerAttachments(chat.id, [...options.attachments]);
      }
      const previousWorkspaceId = activeId;
      selectWorkspace(workspaceId);
      try {
        await navigate({ to: "/chat/$chatId", params: { chatId: chat.id } });
      } catch (error) {
        if (!reusable) discardChatDraft(chat.id);
        if (previousWorkspaceId && previousWorkspaceId !== workspaceId) {
          selectWorkspace(previousWorkspaceId);
        }
        throw error;
      }
      requestChatDraftComposerFocus(chat.id);
      return chat.id;
    },
    [
      activeId,
      appendReconciliationRequired,
      cancelEnvironmentAgent,
      environmentAgentBusy,
      navigate,
      navigationBlockedReason,
      selectWorkspace,
    ],
  );
  const openNewChat = React.useCallback(
    async (initialText?: string) => {
      if (!activeId) {
        toast.info("Choose a workspace before starting a chat.");
        return;
      }
      await openNewChatIn(activeId, initialText);
    },
    [activeId, openNewChatIn],
  );
  const openFolderForNewChat = React.useCallback(async () => {
    if (appendReconciliationRequired) {
      toast.error("Reload Aiden before creating another chat.");
      return;
    }
    if (navigationBlockedReason) {
      toast.info(navigationBlockedReason);
      return;
    }
    const workspace = await workspacesApi.createFromFolder();
    if (!workspace) return;
    // The active-workspace provider only accepts ids it has already listed.
    await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
    await openNewChatIn(workspace.id);
  }, [appendReconciliationRequired, navigationBlockedReason, openNewChatIn, queryClient]);
  // Clone repository… from New chat in…: the draft being viewed (or a new one
  // in the active workspace) opens its workspace menu in the Clone view.
  const cloneRepositoryForNewChat = React.useCallback(
    async (options?: { url?: string; initialText?: string }) => {
      const initialUrl = options?.url?.trim() || undefined;
      const initialText = options?.initialText?.trim() || undefined;
      const menuOptions = initialUrl ? { initialUrl } : undefined;
      const viewedChatId = chatIdFromPath(pathname);
      if (!initialText && viewedChatId && draftWorkspaceMenu(viewedChatId)) {
        requestDraftWorkspaceMenu(viewedChatId, "clone", menuOptions);
        return;
      }
      if (!activeId) {
        toast.info("Choose a workspace before starting a chat.");
        return;
      }
      const chatId = await openNewChatIn(activeId, initialText);
      if (chatId) requestDraftWorkspaceMenu(chatId, "clone", menuOptions);
    },
    [activeId, openNewChatIn, pathname],
  );
  const newChatActions = React.useMemo<NewChatActions>(
    () => ({
      openNewChatIn: async (workspaceId, options) => {
        let gitMode: ChatDraftGitMode | undefined = options?.gitMode;
        let worktree: ChatDraftWorktree | undefined;
        if (options?.newWorktree) {
          // ⌥↵: only a repository with a commit can start a new worktree.
          // A local status read; nothing is created until the first send.
          const git = await queryClient
            .fetchQuery({
              queryKey: queryKeys.git(workspaceId),
              queryFn: () => workspacesApi.gitInfo(workspaceId),
              staleTime: 5_000,
            })
            .catch(() => undefined);
          if (git?.isRepo && !git.unborn) {
            gitMode = "worktree";
            worktree = seedDraftWorktreeFromGitInfo(readChatDraftGitMemory(workspaceId), git);
          }
        }
        // The draft's id, or undefined when nothing opened (navigation blocked).
        return openNewChatIn(
          workspaceId,
          options?.initialText || undefined,
          gitMode || worktree
            ? { ...(gitMode ? { gitMode } : {}), ...(worktree ? { worktree } : {}) }
            : {},
        );
      },
      openFolderForNewChat,
      cloneRepositoryForNewChat,
    }),
    [cloneRepositoryForNewChat, openFolderForNewChat, openNewChatIn, queryClient],
  );
  // ⌘⇧O: a draft on screen moves to the chosen folder; anywhere else a new
  // draft opens there.
  useCommandHandler(
    "workspace.openFolder",
    async () => {
      const draftMenu = draftWorkspaceMenu(chatIdFromPath(pathname));
      if (draftMenu) await draftMenu.openFolder();
      else await openFolderForNewChat();
    },
    !appendReconciliationRequired,
  );
  const newChatAvailable = Boolean(activeId) && !appendReconciliationRequired;
  useCommandHandler("chat.new", () => openNewChat(), newChatAvailable);
  useCommandHandler("chat.newIn", () => openMode("newChatIn"), newChatAvailable);
  React.useEffect(
    () =>
      onAssistantAutomationComposerRequested((draft) => {
        void openNewChat(draft);
      }),
    [openNewChat],
  );
  React.useEffect(() => {
    void appApi.setCloseGuard({
      dirty: environmentGuards.editorState.dirty,
      gitBusy: environmentGuards.gitOperationBusy,
      path: environmentGuards.editorState.path ?? undefined,
      saving: environmentGuards.editorState.saving,
    });
  }, [
    environmentGuards.editorState.dirty,
    environmentGuards.editorState.path,
    environmentGuards.editorState.saving,
    environmentGuards.gitOperationBusy,
  ]);

  React.useEffect(
    () => () => {
      void appApi.setCloseGuard({ dirty: false, gitBusy: false, saving: false });
    },
    [],
  );

  React.useEffect(() => {
    const preventUnprotectedUnload = (event: BeforeUnloadEvent) => {
      if (consumeRendererLifecycleUnloadApproval()) return;
      if (!rendererLifecycleGuarded()) return;
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", preventUnprotectedUnload);
    return () => window.removeEventListener("beforeunload", preventUnprotectedUnload);
  }, []);

  React.useEffect(() => {
    return onNotification("schedule:updated", () => {
      void Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.scheduledTasks }),
        queryClient.invalidateQueries({ queryKey: queryKeys.chats }),
      ]);
    });
  }, [queryClient]);

  React.useEffect(() => {
    return onNotification("workspaces:changed", (payload: unknown) => {
      const update =
        payload && typeof payload === "object"
          ? (payload as { kind?: unknown; workspace?: Workspace })
          : undefined;
      if (
        update?.kind === "created" &&
        update.workspace &&
        typeof update.workspace.id === "string"
      ) {
        upsertCreatedWorkspaceInCache(queryClient, update.workspace);
        return;
      }
      void Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.workspaces }),
        queryClient.invalidateQueries({ queryKey: queryKeys.chats }),
      ]);
    });
  }, [queryClient]);

  React.useEffect(() => subscribeGitQuerySync(queryClient, onNotification), [queryClient]);
  React.useEffect(() => subscribeHostNewChatModel(onNotification), []);
  React.useEffect(() => {
    void mirrorNewChatModelToHost(settingsApi).catch(() => undefined);
  }, []);
  React.useEffect(() => subscribeWorkspaceFilesSync(queryClient, onNotification), [queryClient]);

  React.useEffect(() => {
    return onNotification("chats:changed", () => {
      void Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.chats }),
        queryClient.invalidateQueries({ queryKey: ["bot-chats"] }),
      ]);
    });
  }, [queryClient]);

  React.useEffect(() => {
    return onNotification("chats:follow-through-changed", (payload: unknown) => {
      const update =
        payload && typeof payload === "object"
          ? (payload as { chatId?: unknown; transcript?: unknown })
          : {};
      const chatId = typeof update.chatId === "string" && update.chatId ? update.chatId : undefined;
      void queryClient.invalidateQueries({
        queryKey: ["chat-follow-through", ...(chatId ? [chatId] : [])],
      });
      // A follow-up notice was saved without a turn to stream it: re-read the transcript.
      if (chatId && update.transcript === true)
        void queryClient.invalidateQueries({ queryKey: queryKeys.chat(chatId) });
    });
  }, [queryClient]);

  React.useEffect(() => {
    // The change carries the goal's view, so the bar updates without a re-read.
    // Main announces a goal that settles on its own, even with no window open.
    return chatsApi.onGoalChanged((chatId, goal) => {
      queryClient.setQueryData(queryKeys.chatGoal(chatId), goal);
    });
  }, [queryClient]);
  // A goal the agent suggested, or the suggestion answered: the card updates without a re-read.
  React.useEffect(
    () =>
      chatsApi.onGoalProposalChanged((chatId, proposal) =>
        queryClient.setQueryData(queryKeys.chatGoalProposal(chatId), proposal),
      ),
    [queryClient],
  );

  React.useEffect(() => {
    return onNotification("chats:child-chats-changed", (payload: unknown) => {
      const leadChatId =
        payload &&
        typeof payload === "object" &&
        typeof (payload as { leadChatId?: unknown }).leadChatId === "string"
          ? (payload as { leadChatId: string }).leadChatId
          : undefined;
      void queryClient.invalidateQueries({
        queryKey: leadChatId ? queryKeys.startedChats(leadChatId) : ["started-chats"],
      });
      // A Bot's Profile lists its chats by Bot, not by lead chat (docs/bots-start-chats.md).
      void queryClient.invalidateQueries({ queryKey: ["bot-started-chats"] });
    });
  }, [queryClient]);

  React.useEffect(() => {
    return onNotification("chats:pull-requests-changed", (payload: unknown) => {
      const chatId =
        payload && typeof payload === "object" && "chatId" in payload
          ? (payload as { chatId?: unknown }).chatId
          : undefined;
      const scoped = typeof chatId === "string" && chatId;
      void Promise.all([
        queryClient.invalidateQueries({
          queryKey: ["chat-pull-requests", ...(scoped ? [chatId] : [])],
        }),
        queryClient.invalidateQueries({
          queryKey: ["chat-current-pull-request", ...(scoped ? [chatId] : [])],
        }),
        queryClient.invalidateQueries({
          queryKey: ["chat-pull-request-pending", ...(scoped ? [chatId] : [])],
        }),
        queryClient.invalidateQueries({ queryKey: ["chat-pull-requests-sidebar"] }),
      ]);
    });
  }, [queryClient]);

  useBotNotificationsSync(queryClient);
  useInboxDockBadgeSync(appApi.setInboxDockBadge, capabilities.badgeCount);

  React.useEffect(
    () =>
      subscribeDetachedTerminalChats(
        onNotification,
        (chat) => {
          if (isChatCacheDeleted(chat.id)) return;
          return (async () => {
            if (isChatCacheDeleted(chat.id)) return;
            const chatKey = queryKeys.chat(chat.id);
            // A rapid A → B → A revisit can have a stale read in flight when the
            // detached terminal payload arrives. Cancel it before installing the
            // durable main-process result so the old read cannot win afterward.
            await queryClient.cancelQueries({ queryKey: chatKey, exact: true });
            if (isChatCacheDeleted(chat.id)) return;
            queryClient.setQueryData<Chat | null>(chatKey, (current) =>
              isChatCacheDeleted(chat.id) ? current : preferLatestTerminalChat(current, chat),
            );
            await queryClient.invalidateQueries({ queryKey: queryKeys.chats });
          })();
        },
        (owner) => reconcileChatCacheAfterIdle(owner.chatId),
        (settlement) => {
          if (isChatCacheDeleted(settlement.chatId)) return true;
          return (async () => {
            if (isChatCacheDeleted(settlement.chatId)) return true;
            const chatKey = queryKeys.chat(settlement.chatId);
            await queryClient.cancelQueries({ queryKey: chatKey, exact: true });
            if (isChatCacheDeleted(settlement.chatId)) return true;
            const current = queryClient.getQueryData<Chat | null>(chatKey);
            const maxMessages = isLocalChatActive(settlement.chatId)
              ? LOCAL_CHAT_MAX_WINDOW_MESSAGES
              : LOCAL_CHAT_WINDOW_PAGE_SIZE;
            const merged = applyChatTurnSettlement(current, settlement, { maxMessages });
            if (!merged.ok) return false;
            queryClient.setQueryData<Chat | null>(chatKey, (latest) =>
              isChatCacheDeleted(settlement.chatId)
                ? latest
                : preferLatestTerminalChat(latest, merged.chat),
            );
            await queryClient.invalidateQueries({ queryKey: queryKeys.chats });
            return true;
          })();
        },
      ),
    [queryClient, reconcileChatCacheAfterIdle],
  );

  React.useEffect(() => subscribeLateReturnedGuidance(onNotification), []);

  React.useEffect(
    () => subscribeChatReadReconciliations((owner) => reconcileChatCacheAfterIdle(owner.chatId)),
    [reconcileChatCacheAfterIdle],
  );

  React.useEffect(
    () =>
      subscribeChatSettlements(onNotification, (settlement) => {
        void reconcileDetachedLifecycleChat(settlement);
        // Main settles each stream on its own. One that ended while the chat
        // stays busy (a phone's turn right after it) is released now instead
        // of draining until the whole chat goes idle.
        void releaseSettledDetachedLifecycleStreams(settlement, {
          settled: (streamIds) => localRunsApi.settled(streamIds),
          refreshChat: async (chatId) => {
            const chatKey = queryKeys.chat(chatId);
            if (isChatCacheDeleted(chatId)) return;
            await queryClient.cancelQueries({ queryKey: chatKey, exact: true });
            if (isChatCacheDeleted(chatId)) return;
            await refreshLocalChatWindow(queryClient, chatId);
            await queryClient.invalidateQueries({ queryKey: queryKeys.chats });
          },
        }).catch(() => {
          // Not proof of settlement; the chat-level idle path still releases it.
        });
      }),
    [queryClient, reconcileDetachedLifecycleChat],
  );

  React.useEffect(() => {
    let disposed = false;
    const reconcileInactiveOwners = (payload: unknown) => {
      const owners = pendingDetachedLifecycleChats();
      const snapshot = parseChatActivitySnapshot(
        payload,
        new Set(owners.map((owner) => owner.chatId)),
      );
      if (!snapshot) return;
      const activeChatIds = new Set(snapshot.activeChatIds);
      for (const owner of owners) {
        if (!activeChatIds.has(owner.chatId)) void reconcileDetachedLifecycleChat(owner);
      }
    };
    // Subscribe before the bootstrap snapshot so no transition falls in between.
    const unsubscribe = onNotification("chats:activity-changed", reconcileInactiveOwners);
    void chatsApi
      .activitySnapshot()
      .then((payload) => {
        if (!disposed) reconcileInactiveOwners(payload);
      })
      .catch(() => {
        // Future activity or settlement events retry recovery.
      });
    return () => {
      disposed = true;
      unsubscribe();
    };
  }, [reconcileDetachedLifecycleChat]);

  React.useEffect(
    () =>
      appControlsApi.onChanged(() => {
        void Promise.all([
          queryClient.invalidateQueries({ queryKey: queryKeys.settings }),
          queryClient.invalidateQueries({ queryKey: queryKeys.webSearch }),
          // The Web pages row reads whether Web Search is on from its own snapshot.
          queryClient.invalidateQueries({ queryKey: queryKeys.webFetch }),
          queryClient.invalidateQueries({ queryKey: queryKeys.workspaces }),
          queryClient.invalidateQueries({ queryKey: queryKeys.skills }),
          queryClient.invalidateQueries({ queryKey: ["skillCatalog"] }),
        ]);
      }),
    [queryClient],
  );

  React.useEffect(() => {
    return onNotification("skills:changed", () => {
      void Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.skills }),
        queryClient.invalidateQueries({ queryKey: ["skillCatalog"] }),
      ]);
    });
  }, [queryClient]);

  React.useEffect(() => {
    // ~/.aiden/config.json was edited outside the app. Only what is sourced
    // from the portable file is stale: its lists, and the Agent Slider that
    // settings reads project from it. Workspaces and the rest of the UI
    // settings are stored machine-locally and cannot change behind our back.
    return onNotification("app:config-externally-changed", () => {
      void Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.settings }),
        queryClient.invalidateQueries({ queryKey: queryKeys.providers }),
        queryClient.invalidateQueries({ queryKey: queryKeys.mcpServers }),
        queryClient.invalidateQueries({ queryKey: queryKeys.mcpPresets }),
        queryClient.invalidateQueries({ queryKey: queryKeys.mcpLaunchApprovals }),
        queryClient.invalidateQueries({ queryKey: queryKeys.skills }),
        queryClient.invalidateQueries({ queryKey: ["skillCatalog"] }),
      ]);
    });
  }, [queryClient]);

  const mountedRef = React.useRef(true);
  React.useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const latestNav = {
    activeId,
    navigate,
    navigationBlockedReason,
    openNewChatIn,
    openSubagentForChat: environmentPanel.openSubagentForChat,
    pathname: router.state.location.pathname,
    queryClient,
  };
  const latestNavRef = React.useRef(latestNav);
  latestNavRef.current = latestNav;

  React.useEffect(() => {
    return onNotification<{ path: string; requestId?: string }>("app:navigate", (payload) => {
      void (async () => {
        const acknowledge = (status: "opened" | "blocked") => {
          if (payload.requestId)
            void appControlsApi.acknowledgeNavigation(payload.requestId, status);
        };
        if (!payload?.path) return;
        if (document.querySelector("[data-onboarding-active='true']")) {
          const blockedByOnboarding = document.querySelector("[data-onboarding-checking='true']")
            ? await waitForOnboardingActiveCheck()
            : true;
          if (!mountedRef.current) {
            acknowledge("blocked");
            return;
          }
          if (blockedByOnboarding) {
            toast.info("Finish onboarding before opening another part of Aiden.");
            acknowledge("blocked");
            return;
          }
        }
        if (payload.path === DEEP_LINK_CHAT_NOT_FOUND_PATH) {
          toast.error(
            "Chat not found. It may have been deleted or isn't available in the main window.",
          );
          acknowledge("opened");
          return;
        }
        const current = latestNavRef.current;
        if (current.navigationBlockedReason) {
          toast.info(current.navigationBlockedReason);
          acknowledge("blocked");
          return;
        }
        const settingsHandoffPrefix = "/quick-chat-handoff/settings/";
        if (payload.path.startsWith(settingsHandoffPrefix)) {
          const section = parseSettingsSection(
            payload.path.slice(settingsHandoffPrefix.length).trim(),
          );
          if (!section) {
            acknowledge("blocked");
            return;
          }
          void current.navigate(settingsLocation(section, { pathname: current.pathname })).then(
            () => acknowledge("opened"),
            () => acknowledge("blocked"),
          );
          return;
        }
        const draftHandoffPrefix = "/quick-chat-handoff/draft/";
        if (payload.path.startsWith(draftHandoffPrefix)) {
          const ticketId = payload.path.slice(draftHandoffPrefix.length).trim();
          if (!ticketId) {
            acknowledge("blocked");
            return;
          }
          void claimChatHandoff({ ticketId })
            .then(async (claimed) => {
              if (!claimed || claimed.kind !== "draft" || !mountedRef.current) {
                acknowledge("blocked");
                return;
              }
              const latest = latestNavRef.current;
              void latest.queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
              if (claimed.providerId && claimed.model) {
                persistModelSelection(claimed.providerId, claimed.model);
              }
              const targetWorkspaceId = claimed.workspaceId || latest.activeId || "default";
              const createdDraftId = await latest.openNewChatIn(targetWorkspaceId, claimed.text, {
                attachments: claimed.attachments as Attachment[],
                ...(claimed.ephemeral ? { ephemeral: true } : {}),
              });
              if (!createdDraftId) {
                acknowledge("blocked");
                return;
              }
              acknowledge("opened");
            })
            .catch(() => acknowledge("blocked"));
          return;
        }
        const chatHandoffPrefix = "/quick-chat-handoff/chat/";
        if (payload.path.startsWith(chatHandoffPrefix)) {
          const targetChatId = payload.path.slice(chatHandoffPrefix.length).trim();
          if (!targetChatId) {
            acknowledge("blocked");
            return;
          }
          notifyPendingChatHandoff(targetChatId);
          void Promise.all([
            current.queryClient.invalidateQueries({ queryKey: queryKeys.workspaces }),
            current.queryClient.invalidateQueries({ queryKey: queryKeys.chat(targetChatId) }),
            current.queryClient.invalidateQueries({ queryKey: queryKeys.chats }),
          ]);
          void current.navigate({ to: "/chat/$chatId", params: { chatId: targetChatId } }).then(
            () => acknowledge("opened"),
            () => {
              consumePendingChatHandoff(targetChatId);
              acknowledge("blocked");
            },
          );
          return;
        }
        const subagentDeepLinkMatch = /^\/chat\/([^/?#]+)\?subagentRunId=([^&#]+)$/u.exec(
          payload.path,
        );
        if (subagentDeepLinkMatch) {
          let targetChatId = "";
          let targetRunId = "";
          try {
            targetChatId = decodeURIComponent(subagentDeepLinkMatch[1]!);
            targetRunId = decodeURIComponent(subagentDeepLinkMatch[2]!);
          } catch {
            acknowledge("blocked");
            return;
          }
          if (!isSafeSubagentIdentifier(targetChatId) || !isSafeSubagentIdentifier(targetRunId)) {
            acknowledge("blocked");
            return;
          }
          void current.navigate({ to: "/chat/$chatId", params: { chatId: targetChatId } }).then(
            () => {
              latestNavRef.current.openSubagentForChat(targetChatId, targetRunId);
              acknowledge("opened");
            },
            () => acknowledge("blocked"),
          );
          return;
        }
        void current.navigate({ to: payload.path }).then(
          () => acknowledge("opened"),
          () => acknowledge("blocked"),
        );
      })();
    });
  }, []);

  React.useEffect(() => {
    const syncFocus = () =>
      document.documentElement.classList.toggle("window-blurred", !document.hasFocus());
    syncFocus();
    window.addEventListener("focus", syncFocus);
    window.addEventListener("blur", syncFocus);
    return () => {
      window.removeEventListener("focus", syncFocus);
      window.removeEventListener("blur", syncFocus);
    };
  }, []);

  return (
    <NewChatActionsProvider value={newChatActions}>
      <div data-app-focus-root tabIndex={-1} className="relative h-full outline-none">
        <Outlet />
        <OnboardingGate
          onOpenBotChat={(botId) => void navigate({ to: "/bots/$botId/chat", params: { botId } })}
        />
        <DockedAssistantDock />
        <LiveSessionHosts navigationBlockedReason={navigationBlockedReason} />
        <DeferredCommandPalette navigationBlockedReason={navigationBlockedReason} />
        <WindowControls />
        <KeyboardRegions />
        <DeferredKeyboardShortcutsDialog />
        <DeferredWorkspaceSettingsDialog />
        <DeferredPairingRequestSheet />
        {capabilities.bots ? <DeferredBotConnectionSetupHost /> : null}
        {capabilities.bots ? (
          <BotBubbleRoot pathname={pathname} navigationBlockedReason={navigationBlockedReason} />
        ) : null}
      </div>
    </NewChatActionsProvider>
  );
}

const LazyAssistantDock = React.lazy(() =>
  import("../components/assistant/assistant-dock").then((module) => ({
    default: module.AssistantDock,
  })),
);
const loadLiveAppControlLayer = () =>
  import("../components/assistant/live-app-control-layer").then((module) => ({
    default: module.LiveAppControlLayer,
  }));
const loadLiveChatToolsHost = () =>
  import("./live-chat-tools-host").then((module) => ({
    default: module.LiveChatToolsHost,
  }));
const LazyLiveAppControlLayer = React.lazy(loadLiveAppControlLayer);
const LazyLiveChatToolsHost = React.lazy(loadLiveChatToolsHost);

/** Runs after both lazy Live tool hosts mount and register their tools. */
function LiveToolHostsReady({ onReady }: { onReady: () => void }) {
  const onReadyRef = React.useRef(onReady);
  onReadyRef.current = onReady;
  React.useEffect(() => {
    onReadyRef.current();
  }, []);
  return null;
}

function LiveSessionHosts({ navigationBlockedReason }: { navigationBlockedReason: string | null }) {
  const [sessionActive, setSessionActive] = React.useState(() =>
    Boolean(liveSessionBus.currentSessionId()),
  );
  const hostsReadyRef = React.useRef(false);
  const hostLoadReleaseRef = React.useRef<(() => void) | null>(null);

  const releaseHostLoad = React.useCallback(() => {
    const release = hostLoadReleaseRef.current;
    hostLoadReleaseRef.current = null;
    release?.();
  }, []);

  const beginHostLoad = React.useCallback(() => {
    if (hostsReadyRef.current || hostLoadReleaseRef.current) return;
    hostLoadReleaseRef.current = liveSessionBus.beginToolHostLoad();
    void Promise.all([loadLiveAppControlLayer(), loadLiveChatToolsHost()]).catch(() => {
      releaseHostLoad();
    });
  }, [releaseHostLoad]);

  React.useEffect(() => {
    if (liveSessionBus.currentSessionId()) {
      beginHostLoad();
      setSessionActive(true);
    }
    const unsubscribe = liveSessionBus.onSession((sessionId) => {
      if (sessionId) {
        beginHostLoad();
        setSessionActive(true);
      } else {
        hostsReadyRef.current = false;
        releaseHostLoad();
        setSessionActive(false);
      }
    });
    return () => {
      unsubscribe();
      hostsReadyRef.current = false;
      releaseHostLoad();
    };
  }, [beginHostLoad, releaseHostLoad]);

  const handleHostsReady = React.useCallback(() => {
    hostsReadyRef.current = true;
    releaseHostLoad();
  }, [releaseHostLoad]);

  if (!sessionActive) return null;
  return (
    <React.Suspense fallback={null}>
      <LazyLiveAppControlLayer />
      <LazyLiveChatToolsHost navigationBlockedReason={navigationBlockedReason} />
      <LiveToolHostsReady onReady={handleHostsReady} />
    </React.Suspense>
  );
}
const LazyAppCommandPalette = React.lazy(() =>
  import("../components/command-palette").then((module) => ({
    default: module.AppCommandPalette,
  })),
);
const LazyKeyboardShortcutsDialog = React.lazy(() =>
  import("../components/keyboard-shortcuts-dialog").then((module) => ({
    default: module.KeyboardShortcutsDialog,
  })),
);
const LazyWorkspaceSettingsDialog = React.lazy(() =>
  import("../components/workspace-settings-dialog").then((module) => ({
    default: module.WorkspaceSettingsDialog,
  })),
);
const LazyPairingRequestSheet = React.lazy(() =>
  import("../components/remote-pairing-request-sheet").then((module) => ({
    default: module.PairingRequestSheet,
  })),
);
const LazyBotConnectionSetupHost = React.lazy(() =>
  import("./bots/bot-connection-setup-host").then((module) => ({
    default: module.BotConnectionSetupHost,
  })),
);
const LazyBotBubbleWindowHost = React.lazy(() =>
  import("../bot-bubbles/window-host").then((module) => ({
    default: module.BotBubbleWindowHost,
  })),
);

function ReadyBeacon({ onReady, children }: { onReady: () => void; children: React.ReactNode }) {
  React.useLayoutEffect(() => {
    onReady();
  }, [onReady]);
  return <>{children}</>;
}

function storedLiveSetupComplete(): boolean {
  try {
    return (
      window.localStorage.getItem("aiden.live.setup-complete") === "true" ||
      window.localStorage.getItem("aiden.gemini-live.setup-complete") === "true"
    );
  } catch {
    return false;
  }
}

function AssistantDock({ rightInset = 0 }: { rightInset?: number }) {
  const { geminiLive } = useAppCapabilities();
  const settings = useSettings();
  const enabled = settings.data ? settings.data.aidenLiveEnabled !== false : false;
  const buttonVisible = settings.data?.aidenLiveButtonVisible !== false;
  const offered = geminiLive && enabled && buttonVisible;
  const [loaded, setLoaded] = React.useState(false);
  const [mounted, setMounted] = React.useState(false);
  const [openRequestNonce, setOpenRequestNonce] = React.useState(0);
  const mountedRef = React.useRef(false);
  mountedRef.current = mounted;

  const requestOpen = React.useCallback(() => {
    void import("../components/assistant/live-app-control-layer");
    void import("./live-chat-tools-host");
    setOpenRequestNonce((current) => current + 1);
    setLoaded(true);
  }, []);

  useCommandHandler("assistant.open", requestOpen, geminiLive && enabled && !mounted);

  React.useEffect(() => {
    if (mounted) return;
    const needsSetup = !storedLiveSetupComplete();
    liveLauncher.publish(
      { offered, sessionActive: false, needsSetup },
      offered ? requestOpen : null,
    );
  }, [mounted, offered, requestOpen]);

  React.useEffect(
    () => () => {
      if (!mountedRef.current) liveLauncher.publish(LIVE_LAUNCH_IDLE, null);
    },
    [],
  );

  // Keep the idle dock node in the DOM while Live is enabled so CSS clearance
  // rules (`:has(> .aiden-live-dock)`) continue lifting floating environment
  // panels above the composer's bottom row before the full dock chunk loads.
  const idleDockPlaceholder =
    geminiLive && enabled ? (
      <div className="aiden-live-dock pointer-events-none absolute z-40" aria-hidden="true" />
    ) : null;
  if (!loaded) return idleDockPlaceholder;
  return (
    <React.Suspense fallback={idleDockPlaceholder}>
      <ReadyBeacon onReady={() => setMounted(true)}>
        <LazyAssistantDock rightInset={rightInset} openRequestNonce={openRequestNonce} />
      </ReadyBeacon>
    </React.Suspense>
  );
}

function DeferredCommandPalette({
  navigationBlockedReason,
}: {
  navigationBlockedReason: string | null;
}) {
  const palette = useCommandPalette();
  const capabilities = useAppCapabilities();
  const [loaded, setLoaded] = React.useState(palette.open);
  const [mounted, setMounted] = React.useState(false);

  React.useLayoutEffect(() => {
    if (palette.open) setLoaded(true);
    else setMounted(false);
  }, [palette.open]);

  useCommandHandler("chat.search", () => palette.openMode("chats"), !mounted);
  useCommandHandler("model.change", () => palette.openMode("models"), !mounted);
  useCommandHandler("provider.manage", () => palette.openMode("providers"), !mounted);
  useCommandHandler("settings.search", () => palette.openMode("settings"), !mounted);
  useCommandHandler("bots.search", () => palette.openMode("bots"), capabilities.bots && !mounted);

  if (!loaded || !palette.open) return null;
  return (
    <React.Suspense fallback={null}>
      <ReadyBeacon onReady={() => setMounted(true)}>
        <LazyAppCommandPalette navigationBlockedReason={navigationBlockedReason} />
      </ReadyBeacon>
    </React.Suspense>
  );
}

function DeferredKeyboardShortcutsDialog() {
  const [loaded, setLoaded] = React.useState(false);
  const [mounted, setMounted] = React.useState(false);
  const returnFocusRef = React.useRef<HTMLElement | null>(null);

  useCommandHandler(
    "shortcuts.show",
    () => {
      returnFocusRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setLoaded(true);
    },
    !mounted,
  );

  if (!loaded) return null;
  return (
    <React.Suspense fallback={null}>
      <ReadyBeacon onReady={() => setMounted(true)}>
        <LazyKeyboardShortcutsDialog initialOpen initialReturnFocus={returnFocusRef.current} />
      </ReadyBeacon>
    </React.Suspense>
  );
}

function DeferredWorkspaceSettingsDialog() {
  const { active } = useActiveWorkspace();
  const activeHasSettings = workspaceHasOwnSettings(active);
  const [initialRequest, setInitialRequest] = React.useState<OpenWorkspaceSettingsRequest | null>(
    null,
  );
  const [loaded, setLoaded] = React.useState(false);
  const [mounted, setMounted] = React.useState(false);

  React.useEffect(() => {
    if (mounted) return;
    return subscribeWorkspaceSettingsOpen((request) => {
      setInitialRequest(request);
      setLoaded(true);
    });
  }, [mounted]);

  useCommandHandler(
    "workspace.settings",
    () => {
      if (active && activeHasSettings) openWorkspaceSettings(active.id, "general");
    },
    activeHasSettings && !mounted,
  );

  if (!loaded) return null;
  return (
    <React.Suspense fallback={null}>
      <ReadyBeacon onReady={() => setMounted(true)}>
        <LazyWorkspaceSettingsDialog initialRequest={initialRequest} />
      </ReadyBeacon>
    </React.Suspense>
  );
}

function DeferredPairingRequestSheet() {
  const queryClient = useQueryClient();
  const [loaded, setLoaded] = React.useState(false);
  const [mounted, setMounted] = React.useState(false);
  // Pairing requests exist only once Remote Access is loaded in main. Ask the
  // cheap always-registered probe first, so a cold launch does not load the
  // Remote runtime; a change push from Remote proves it is loaded.
  const [remotePushed, setRemotePushed] = React.useState(false);
  const runtime = useQuery({
    queryKey: queryKeys.aidenRemoteRuntimeLoaded,
    queryFn: aidenRemoteApi.runtimeLoaded,
    retry: false,
    refetchOnWindowFocus: true,
    enabled: !mounted && !remotePushed,
  });
  const remoteLoaded = remotePushed || runtime.data === true;
  const requests = useQuery({
    queryKey: queryKeys.aidenRemotePairingRequests,
    queryFn: aidenRemoteApi.listPairingRequests,
    retry: false,
    refetchOnWindowFocus: true,
    enabled: !mounted && remoteLoaded,
  });

  React.useEffect(() => {
    if (mounted) return;
    return aidenRemoteApi.onPairingRequestsChanged(() => {
      setRemotePushed(true);
      void queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemotePairingRequests });
      void queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
    });
  }, [mounted, queryClient]);

  const hasRequests = (requests.data?.length ?? 0) > 0;
  React.useLayoutEffect(() => {
    if (hasRequests) setLoaded(true);
  }, [hasRequests]);

  if (!loaded) return null;
  return (
    <React.Suspense fallback={null}>
      <ReadyBeacon onReady={() => setMounted(true)}>
        <LazyPairingRequestSheet />
      </ReadyBeacon>
    </React.Suspense>
  );
}

function DeferredBotConnectionSetupHost() {
  const [initialPluginId, setInitialPluginId] = React.useState<string | null>(null);
  const [loaded, setLoaded] = React.useState(false);
  const [mounted, setMounted] = React.useState(false);

  React.useEffect(() => {
    if (mounted) return;
    return onNotification("bots:connections:setup", (payload: { pluginId?: unknown }) => {
      if (typeof payload?.pluginId === "string") {
        setInitialPluginId(payload.pluginId);
        setLoaded(true);
      }
    });
  }, [mounted]);

  if (!loaded) return null;
  return (
    <React.Suspense fallback={null}>
      <ReadyBeacon onReady={() => setMounted(true)}>
        <LazyBotConnectionSetupHost initialPluginId={initialPluginId} />
      </ReadyBeacon>
    </React.Suspense>
  );
}

/**
 * Bot bubbles in the main window (docs/bot-bubbles.md): `bots.bubble` (⌥⌘B)
 * shrinks the open Bot chat into a head, "Open in Aiden" from a head opens its
 * chat here, and heads draw inside this window when they can't float over
 * other apps. Its own component, so a bubble change redraws only this.
 */
function BotBubbleRoot({
  pathname,
  navigationBlockedReason,
}: {
  pathname: string;
  navigationBlockedReason: string | null;
}) {
  const navigate = useNavigate();
  const bubbles = useBotBubbles();
  const openBotId = botChatRouteBotId(pathname);
  useCommandHandler(
    "bots.bubble",
    () => {
      if (!openBotId) return;
      void bubbleBot({ id: openBotId, name: "this Bot" }, botChatSourceRect());
    },
    openBotId !== null && bubbles.host !== "off" && !isBotBubbled(bubbles, openBotId),
  );
  const blockedRef = React.useRef(navigationBlockedReason);
  blockedRef.current = navigationBlockedReason;
  React.useEffect(
    () =>
      botBubblesApi.onShowChat((botId) => {
        if (blockedRef.current) {
          toast.info(blockedRef.current);
          return;
        }
        void navigate(botChatPath(botId));
      }),
    [navigate],
  );
  if (bubbles.host !== "window" || bubbles.bubbles.length === 0) return null;
  return (
    <React.Suspense fallback={null}>
      <LazyBotBubbleWindowHost />
    </React.Suspense>
  );
}
