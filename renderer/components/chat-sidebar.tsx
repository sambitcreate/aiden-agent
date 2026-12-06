import {
  createChatDraft,
  discardChatDraft,
  listChatDrafts,
  requestChatDraftComposerFocus,
  subscribeChatDrafts,
} from "../lib/chat-draft";
import { openWorkspaceSettings } from "../lib/workspace-settings-dialog-state";
import { workspaceHasOwnSettings } from "../lib/workspace-settings-view";
import { useNewChatActions } from "../lib/new-chat-actions";
import { HistoryNavButtons } from "./history-nav";
import { forkedFromLabel } from "../lib/chat-copy-view";
import { startedByLabel, type ChatLeadNames } from "../lib/chat-lineage";
// Unified workspace/chat sidebar with workspace-grouped, recent, and
// Inbox (Beta) views, route-driven selection, and workspace/chat actions.

import * as React from "react";
import {
  workspaceDisplayName,
  workspaceDisplayNameMap,
  workspaceSecondaryLabel,
  type WorkspacePathPreferences,
} from "../lib/workspace-path-display";
import { WorkspacePathLabel } from "./workspace-path-label";
import {
  indexWorkspacesById,
  isNoWorkspace,
  NO_WORKSPACE_GROUP_LABEL,
  resolveSidebarGroupWorkspaceId,
} from "../lib/no-workspace";
import { persistedChatWorkspaceId } from "../shared/chat-workspace";
import {
  discardRefusedDesignCanvas,
  getRefusedDesignCanvasVersion,
  hasRefusedDesignCanvas,
  subscribeRefusedDesignCanvas,
} from "../design/design-refused-store";
import { useWorkspacePathPreferences } from "../lib/use-workspace-path-preferences";
import { useNavigate, useRouterState } from "@tanstack/react-router";
import { keepPreviousData, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertDialog,
  Badge,
  Button,
  Dialog,
  DropdownMenuItem,
  DropdownMenuSeparator,
  EmptyState,
  Input,
  Sidebar,
  SidebarFooter,
  SidebarList,
  SidebarListGroup,
  SidebarListItem,
  SplitView,
  Text,
  toast,
} from "./ui";
import { Progress } from "./ui-primitives";
import {
  ChevronLeft,
  Folder,
  FolderPlus,
  Loader2,
  MessageCircle,
  Plus,
  Settings,
  SquarePen,
  UserRound,
} from "lucide-react";
import { SidebarPrimaryNav } from "./sidebar-primary-nav";
import { appUpdatesApi, chatsApi, gitApi, peerHostsApi, workspacesApi } from "../lib/ipc";
import { useAppendReconciliationRequired } from "../lib/append-reconciliation";
import {
  CHAT_TITLE_FADE_OUT_MS,
  createChatTitleReveal,
  type ChatTitleRevealEvent,
} from "../lib/chat-title-reveal";
import {
  COMMAND_CHAT_SHORTCUT_REVEAL_MS,
  chatShortcutRevealModifierSets,
  createSidebarChatShortcutAssignments,
  sidebarChatNavigationTargets,
} from "../lib/sidebar-chat-shortcuts";
import { useHeldModifierReveal } from "../lib/use-held-modifier-reveal";
import {
  queryKeys,
  useAllRegularChats,
  useBots,
  useFoundationModelsConnection,
  useScheduledTasks,
  useSidebarChatPullRequests,
} from "../lib/queries";
import { chatDeleteTaskNote } from "./chat-task-chips";
import {
  MAX_SIDEBAR_PULL_REQUEST_CHATS,
  type ChatSidebarPullRequests,
} from "../shared/chat-pull-requests";
import type { ChatTriageEntry } from "../shared/chat-triage";
import { localComputerNoun } from "../shared/computer-noun";
import { useActiveWorkspace } from "../lib/workspace-context";
import { useEnvironmentActions, useEnvironmentGuards } from "./environment-panel";
import type { FilesEditorState } from "./files-panel";
import type { ChatMeta, Workspace } from "../lib/types";
import { useCommandActions, useCommandHandler } from "../lib/command-system";
import type { CommandId } from "../shared/keybindings";
import { ariaKeyShortcut, prettyAccelerator } from "../shared/keybindings";
import { removeDeletedChatFromCache } from "../lib/chat-deletion-cache";
import { useAppUpdateSnapshot } from "../lib/use-app-update-snapshot";
import { usePresence } from "../lib/use-presence";
import { updateRestartError, type AppUpdateSnapshot } from "../shared/app-update";
import { useChatActivityState, useChatReadMarkers } from "../lib/use-chat-activity";
import { chatRowStateFor } from "../lib/chat-activity";
import { isChatUnread, type ChatRowState } from "../shared/chat-row-state";
import {
  CHAT_ROW_INBOX_ACTIONS,
  ChatRow,
  type ChatRowInbox,
  type ChatRowMenu,
} from "./sidebar/chat-row";
import { InboxView, type InboxRowContext, type InboxViewHandle } from "./sidebar/inbox-view";
import {
  botInboxRows,
  botInboxKey,
  remoteBotInboxRows,
  filterInboxEntries,
  INBOX_SHORTCUT_LIMIT,
  inboxRowAction,
  inboxShortcutTargets,
  resolveInboxEntry,
  localInboxEntries,
  markReadThroughMessageId,
  pendingAttentionRequest,
  remoteInboxEntries,
  type InboxEntry,
} from "../lib/sidebar-inbox-view";
import { RowGroup } from "./sidebar/row-group";
import { SectionHeader } from "./sidebar/section-header";
import { SidebarOverflowMenu } from "./sidebar/sidebar-overflow-menu";
import { remoteChatRowMenu } from "./sidebar/remote-chat-row-menu";
import { inboxTriageMenuItems } from "./sidebar/inbox-triage-menu";
import { useInboxTriage, type InboxTriageRow } from "../lib/use-inbox-triage";
import { inboxTriageOffer, settledInboxReads, withInboxReadsPending } from "../lib/inbox-triage";
import { userFacingErrorMessage } from "../lib/ipc-error";
import { environmentWorkBlockedReason } from "../lib/history-navigation";
import { RemoteHostAdapter, remoteHostCapabilities } from "../lib/hosts/remote-host-adapter";
import { isRevisionConflict, type HostChatCapability } from "../lib/hosts/host-chat-adapter";
import { ChatRowContextGlyphs } from "./chat-row-context";
import { sidebarPullRequestChatIds } from "../lib/chat-row-context";
import { RemoteConnectionPopover } from "./remote-connection-popover";
import { useAppCapabilities } from "../lib/app-capabilities";
import {
  botChatPath,
  botListLocation,
  botRouteBotId,
  hostBotChatRouteKey,
  sidebarShowsBotList,
} from "../lib/bot-routes";
import { useRemoteBots } from "../main/remote-bots";
import { rovingItems, useRovingRows } from "../lib/roving-rows";
import { useRowSelection } from "../lib/use-row-selection";
import { focusAfterRemoval } from "../lib/focus-recovery";
import { bulkFailureMessage, runInOrder } from "../lib/bulk-delete";
import { SelectionBar } from "./sidebar/selection-bar";
import { BotSidebar } from "../main/bots/bot-sidebar";
import { useBotRows } from "../main/bots/bot-sidebar-rows";
import {
  botSidebarPreferenceActions,
  useBotSidebarPreferencesWhen,
} from "../main/bots/use-bot-sidebar-preferences";
import { isBotUnread } from "../lib/bot-sidebar-preferences";
import { AvatarFace } from "./bot-avatar";
import {
  localSidebarChats,
  localSidebarProjects,
  scopedLocalSidebar,
  type LocalSidebarChat,
  type LocalSidebarProject,
} from "../lib/sidebar-workspace-groups";
import {
  canMoveProjectKey,
  displayedSidebarChats,
  latestProjectChat,
  LOCAL_SIDEBAR_HOST_ID,
  mergeProjectOrder,
  moveProjectKey,
  moveProjectKeyTo,
  organizeSidebar,
  projectOrderKey,
  visibleProjectChats,
  type SidebarChatSort,
  type SidebarMachineFilter,
  type SidebarOrganization,
  type SidebarProjectGroup,
  type SidebarProjectGrouping,
  type SidebarPreferences,
  type SidebarProjectSort,
  type SidebarView,
} from "../lib/sidebar-organization";
import {
  readSidebarPreferences,
  useSidebarPreferencesFromOtherWindows,
  useSidebarView,
  writeSidebarPreferences,
} from "../lib/use-sidebar-view";
import { SidebarOrganizeMenuItems } from "./sidebar-organize-menu";
import {
  combineSidebarRows,
  effectiveMachineFilter,
  isRemoteSidebarChat,
  isRemoteSidebarProject,
  machineFilterLabel,
  projectEntryMachineLabels,
  remoteChatRowActions,
  remoteSidebarRows,
  type RemoteSidebarChat,
  type RemoteSidebarProject,
  type SidebarProjectEntry,
} from "../lib/sidebar-remote-groups";
import {
  useLocalRepositoryIdentities,
  usePeerHostSidebar,
  type PeerHostSidebarData,
} from "../lib/hosts/use-peer-host-sidebar";
import { MachineBadges, MachineFilterChip, RemoteHostStatusList } from "./sidebar-remote";

const AIDEN_MARK_URL = new URL("../../resources/app-icon.png", import.meta.url).href;
const COLLAPSED_WORKSPACE_CHAT_LIMIT = 4;
const NO_REMOTE_CAPABILITIES: ReadonlySet<HostChatCapability> = new Set();
const MARK_READ_FAILED = "Aiden could not mark that chat read.";
const EMPTY_PULL_REQUESTS: Record<string, ChatSidebarPullRequests> = {};
const EMPTY_COMBINED_SIDEBAR = {
  projects: [] as SidebarProjectEntry<LocalSidebarProject>[],
  chats: [] as (LocalSidebarChat | RemoteSidebarChat)[],
};
const EMPTY_ORGANIZED_SIDEBAR: SidebarOrganization<
  SidebarProjectEntry<LocalSidebarProject>,
  LocalSidebarChat | RemoteSidebarChat
> = {
  projectGroups: [],
  projectOrder: [],
  chatSections: [],
};

interface ChatSidebarProps {
  activeChatId: string | undefined;
  /** The open chat when it lives on a paired host; kept apart from local chat IDs. */
  activeRemoteChat?: { hostId: string; chatId: string } | null;
  titleReveal?: ChatTitleRevealEvent | null;
  /**
   * Shows only this workspace's chats, under a ‹ All workspaces row (design
   * mode scopes the sidebar to the open chat's workspace). Null or left out
   * shows every workspace, as does a scope with no chats in it right now.
   */
  scopeWorkspaceId?: string | null;
  /** The person chose ‹ All workspaces. */
  onClearScope?: () => void;
  /**
   * The workspace the person cleared the scope from, offered back as a
   * "Show only <workspace>" row above the full list.
   */
  restorableScopeWorkspaceId?: string | null;
  /** The person chose "Show only <workspace>". */
  onRestoreScope?: () => void;
}

type SidebarEntry = SidebarProjectEntry<LocalSidebarProject>;
type SidebarRow = LocalSidebarChat | RemoteSidebarChat;
type SyncedSidebarField =
  | "chatSort"
  | "projectSort"
  | "projectOrder"
  | "expandedWorkspaceIds"
  | "machineFilter"
  | "projectGrouping";

/**
 * The remote chat a rename dialog is for. It names the chat, not a revision:
 * the host moves the revision on every write (a Working chat moves it often),
 * so the rename reads it from the newest feed row when it is saved.
 */
interface RemoteRenameTarget {
  hostId: string;
  chatId: string;
  hostLabel: string;
}

function workspaceAccessibleName(
  workspace: Workspace,
  preferences: WorkspacePathPreferences,
  workspaces: readonly Workspace[],
): string {
  // The Chats group stands for every hidden No workspace folder; its own folder is no name for it.
  if (isNoWorkspace(workspace)) return NO_WORKSPACE_GROUP_LABEL;
  return [
    workspaceDisplayName(workspace, workspaces),
    workspaceSecondaryLabel(workspace, preferences),
  ]
    .filter(Boolean)
    .join(", ");
}

function updateBannerKey(snapshot: AppUpdateSnapshot): string | null {
  switch (snapshot.status) {
    case "downloading":
    case "ready":
      return `${snapshot.status}:${snapshot.version}`;
    case "error":
      return `${snapshot.status}:${snapshot.error}:${snapshot.version ?? "unknown"}`;
    case "checking":
    case "idle":
      return null;
  }
}

function UpdateReadyBanner({ blockedReason }: { blockedReason?: string }) {
  const snapshot = useAppUpdateSnapshot();
  const [dismissedKey, setDismissedKey] = React.useState<string | null>(null);
  const [restarting, setRestarting] = React.useState(false);
  const [retrying, setRetrying] = React.useState(false);
  const bannerRef = React.useRef<HTMLElement>(null);
  const [displayedSnapshot, setDisplayedSnapshot] = React.useState<AppUpdateSnapshot>(snapshot);
  const titleId = React.useId();
  const bannerKey = updateBannerKey(snapshot);
  const open = bannerKey !== null && dismissedKey !== bannerKey;

  React.useEffect(() => {
    if (snapshot.status !== "ready") setRestarting(false);
    if (snapshot.status !== "error") setRetrying(false);
    if (bannerKey === null) setDismissedKey(null);
  }, [bannerKey, snapshot.status]);

  // Keep the banner mounted, showing what it last said, through its exit animation.
  const { rendered: present } = usePresence(open, bannerRef);
  React.useLayoutEffect(() => {
    if (open) setDisplayedSnapshot(snapshot);
  }, [open, snapshot]);

  const restart = async () => {
    if (!open) return;
    if (blockedReason) {
      toast.info(blockedReason);
      return;
    }
    setRestarting(true);
    try {
      const result = await appUpdatesApi.restart();
      const message = updateRestartError(result);
      if (message) {
        setRestarting(false);
        toast.error(message);
      } else {
        window.setTimeout(() => setRestarting(false), 10_000);
      }
    } catch (error) {
      setRestarting(false);
      toast.error(error instanceof Error ? error.message : "Aiden could not restart.");
    }
  };

  const retry = async () => {
    if (!open || displayedSnapshot.status !== "error") return;
    setRetrying(true);
    try {
      const result = await appUpdatesApi.check();
      if (result.outcome === "unavailable") {
        setRetrying(false);
        toast.error("Automatic updates are unavailable in this build.");
      }
    } catch {
      setRetrying(false);
      toast.error("Aiden could not start another update check.");
    }
  };

  if (!present || updateBannerKey(displayedSnapshot) === null) return null;

  const displayedVersion =
    displayedSnapshot.status === "downloading" ||
    displayedSnapshot.status === "ready" ||
    displayedSnapshot.status === "error"
      ? displayedSnapshot.version
      : null;
  const title =
    displayedSnapshot.status === "downloading"
      ? "Downloading update"
      : displayedSnapshot.status === "error"
        ? displayedSnapshot.error === "download-failed"
          ? "Update download failed"
          : "Update check failed"
        : "Update ready";
  const description =
    displayedSnapshot.status === "downloading"
      ? displayedSnapshot.percent === null
        ? "Preparing the download…"
        : `${Math.floor(displayedSnapshot.percent)}% downloaded`
      : displayedSnapshot.status === "error"
        ? "Check your connection and try again."
        : (blockedReason ?? "Restart to finish installing.");

  return (
    <section
      ref={bannerRef}
      aria-labelledby={titleId}
      aria-hidden={!open ? true : undefined}
      className="app-update-banner mb-2 origin-bottom rounded-card bg-control/70 px-3 py-3 text-primary"
      data-state={open ? "open" : "closed"}
      inert={!open ? true : undefined}
    >
      <div className="flex items-start gap-2.5">
        <img src={AIDEN_MARK_URL} alt="" className="size-8 shrink-0" />
        <div className="min-w-0 flex-1">
          <h2 id={titleId} className="text-small-strong">
            {title}
          </h2>
          {displayedVersion ? (
            <p className="mt-0.5 truncate text-small text-secondary">
              Aiden Agent {displayedVersion}
            </p>
          ) : null}
        </div>
      </div>
      <p className="mt-2 text-small text-secondary">{description}</p>
      {displayedSnapshot.status === "downloading" && displayedSnapshot.percent !== null ? (
        <Progress
          className="mt-2"
          label="Update download progress"
          value={displayedSnapshot.percent}
        />
      ) : null}
      <div className="mt-2 flex items-center justify-end gap-1">
        <Button
          size="small"
          variant="transparent"
          disabled={!open || restarting || retrying}
          onClick={() => setDismissedKey(updateBannerKey(displayedSnapshot))}
        >
          {displayedSnapshot.status === "ready" ? "Later" : "Hide"}
        </Button>
        {displayedSnapshot.status === "error" ? (
          <Button
            size="small"
            variant="accent"
            disabled={!open || retrying}
            onClick={() => void retry()}
          >
            {retrying ? (
              <Loader2
                className="motion-safe:animate-spin motion-reduce:animate-none"
                aria-hidden="true"
              />
            ) : null}
            {retrying ? "Retrying…" : "Try again"}
          </Button>
        ) : displayedSnapshot.status === "ready" ? (
          <Button
            size="small"
            variant="accent"
            disabled={!open || restarting || Boolean(blockedReason)}
            title={blockedReason}
            onClick={() => void restart()}
          >
            {restarting ? (
              <>
                <Loader2
                  className="motion-safe:animate-spin motion-reduce:animate-none"
                  aria-hidden="true"
                />
                Restarting…
              </>
            ) : (
              "Update and restart"
            )}
          </Button>
        ) : null}
      </div>
    </section>
  );
}

function GeneratedTitleReveal({ previousTitle, title }: { previousTitle: string; title: string }) {
  const characters = createChatTitleReveal(title);

  return (
    <span className="inline-grid max-w-full">
      <span className="sr-only">{title}</span>
      <span
        aria-hidden="true"
        className="chat-title-reveal-previous col-start-1 row-start-1 truncate"
      >
        {previousTitle}
      </span>
      <span aria-hidden="true" className="col-start-1 row-start-1 whitespace-nowrap">
        {characters.map(({ value, delayMs }, index) => (
          <span
            className="chat-title-reveal-character inline-block"
            key={`${index}-${value}`}
            style={{ animationDelay: `${CHAT_TITLE_FADE_OUT_MS + delayMs}ms` }}
          >
            {value === " " ? "\u00a0" : value}
          </span>
        ))}
      </span>
    </span>
  );
}

/** A paired host's row for triage, with the entry its summary reports (revision 50). */
function remoteTriageRow(chat: RemoteSidebarChat): InboxTriageRow {
  return { key: chat.key, hostId: chat.hostId, chatId: chat.chatId, reported: chat.triage ?? null };
}

function buildInboxRowParts(
  entry: InboxEntry,
  context: InboxRowContext,
  markRead: () => void,
  hasHosts: boolean,
  remoteCapabilities?: ReadonlySet<HostChatCapability>,
): ChatRowInbox {
  const remoteCanMarkRead =
    entry.source.kind === "remote" && (remoteCapabilities?.has("markRead") ?? false);
  // A dimmed row (held after it left, or its host offline) offers no action.
  const action = context.dimmed
    ? null
    : inboxRowAction(entry, context.section, context.status, remoteCanMarkRead);
  return {
    meta: hasHosts ? `${entry.project} · ${entry.hostLabel}` : entry.project,
    status: context.status,
    ...(context.description ? { description: context.description } : {}),
    unread: entry.signals.unread && !entry.signals.isOpen,
    dimmed: context.dimmed,
    ...(action
      ? {
          action: {
            kind: action,
            onSelect: () => {
              context.touch();
              markRead();
            },
          },
        }
      : {}),
  };
}

function buildInboxTriageItems(
  parts: Parameters<ChatRowMenu>,
  entry: InboxEntry,
  context: InboxRowContext,
  row: InboxTriageRow,
  disabled: boolean,
  markRead: (() => Promise<void>) | null,
  triageAct: SidebarRowDispatch["triageAct"],
) {
  const offered = inboxTriageOffer(entry.signals, Date.now());
  const offer = offered.alsoMarkRead && !markRead ? { ...offered, doneAndSnooze: false } : offered;
  return inboxTriageMenuItems(parts, {
    pinned: entry.signals.pinnedAt !== undefined,
    offer,
    disabled,
    onAct: (kind, until) => {
      context.touch();
      const readAfter =
        offer.alsoMarkRead && markRead && (kind === "done" || kind === "snooze") ? markRead : null;
      // The output the row shows: a read sent with the action covers it, and Undo knows whether an older Done still held.
      const { lastAssistantAt, lastAssistantMessageId } = entry.signals;
      const target = { ...row, readThrough: { lastAssistantAt, lastAssistantMessageId } };
      void triageAct(kind, [target], until, readAfter ? { markRead: readAfter } : undefined);
    },
  });
}

interface SidebarRowDispatch {
  openChat: (chat: ChatMeta) => void;
  prefetchChat: (chatId: string) => void;
  openRemoteChat: (chat: RemoteSidebarChat) => void;
  openBotChat: (botId: string) => void;
  openHostBot: (hostId: string, botId: string) => void;
  renameWithApple: (chat: ChatMeta) => void;
  markLocalChatRead: (chat: ChatMeta) => void;
  markLocalChatReadForTriage: (chat: ChatMeta) => Promise<void>;
  markRemoteChatRead: (chat: RemoteSidebarChat) => void;
  sendRemoteChatRead: (chat: RemoteSidebarChat) => Promise<void>;
  markBotReplySeen: (botId: string, lastReplyAt: number | null) => void;
  triageAct: ReturnType<typeof useInboxTriage>["act"];
  openRename: (chat: ChatMeta) => void;
  openRemoteRename: (target: RemoteRenameTarget, initialTitle: string) => void;
  openDelete: (chat: ChatMeta) => void;
}

const LocalSidebarChatRow = React.memo(function LocalSidebarChatRow({
  chat,
  selected,
  rowState,
  unread,
  indented,
  liveContext,
  workspace,
  pullRequests,
  pullRequestsKnown,
  forkedFrom,
  startedByChat,
  shortcutHint,
  shortcutsRevealed,
  ariaKeyShortcuts,
  renamingWithApple,
  anyRenamingWithApple,
  showAppleRename,
  appleRenameReady,
  foundationModelsLoading,
  appleRenameDetail,
  titleRevealVersion,
  titleRevealPreviousTitle,
  selectId,
  inSelection,
  inboxEntry,
  inboxContext,
  hasHosts,
  dispatchRef,
  onMenuOpen,
}: {
  chat: ChatMeta;
  selected: boolean;
  rowState: ChatRowState;
  unread: boolean;
  indented: boolean;
  liveContext: boolean;
  workspace: Workspace | undefined;
  pullRequests: ChatSidebarPullRequests | undefined;
  pullRequestsKnown: boolean;
  forkedFrom: string | undefined;
  startedByChat: string | undefined;
  shortcutHint: string | undefined;
  shortcutsRevealed: boolean;
  ariaKeyShortcuts: string | undefined;
  renamingWithApple: boolean;
  anyRenamingWithApple: boolean;
  showAppleRename: boolean;
  appleRenameReady: boolean;
  foundationModelsLoading: boolean;
  appleRenameDetail: string;
  titleRevealVersion: number | undefined;
  titleRevealPreviousTitle: string | undefined;
  selectId: string | undefined;
  inSelection: boolean;
  inboxEntry?: InboxEntry;
  inboxContext?: InboxRowContext;
  hasHosts: boolean;
  dispatchRef: React.RefObject<SidebarRowDispatch>;
  onMenuOpen: () => void;
}) {
  const status = React.useMemo(
    () => ({ state: rowState, unread, failed: chat.lastAssistantFailed === true }),
    [chat.lastAssistantFailed, rowState, unread],
  );
  const contextGlyphs = React.useMemo(
    () => (
      // Only rows in a group the user expanded (not one search opened)
      // read live branch PRs, as the old group indicator did, and only
      // once their dismissals are known.
      <ChatRowContextGlyphs
        workspace={workspace}
        pullRequests={pullRequests}
        live={liveContext && pullRequestsKnown}
      />
    ),
    [liveContext, pullRequests, pullRequestsKnown, workspace],
  );
  const titleContent =
    titleRevealVersion !== undefined && titleRevealPreviousTitle !== undefined ? (
      <GeneratedTitleReveal
        key={`${chat.id}-${titleRevealVersion}`}
        previousTitle={titleRevealPreviousTitle}
        title={chat.title}
      />
    ) : (
      chat.title
    );
  const inboxParts = React.useMemo(
    () =>
      inboxEntry && inboxContext
        ? buildInboxRowParts(
            inboxEntry,
            inboxContext,
            () => dispatchRef.current.markLocalChatRead(chat),
            hasHosts,
          )
        : undefined,
    [chat, dispatchRef, hasHosts, inboxContext, inboxEntry],
  );
  const inboxAction = inboxParts?.action;
  const menuItems = React.useCallback<ChatRowMenu>(
    (Item, Separator, SubMenu) => (
      <>
        {inboxAction ? (
          <>
            <Item
              icon={CHAT_ROW_INBOX_ACTIONS[inboxAction.kind].menuIcon}
              onSelect={inboxAction.onSelect}
            >
              {CHAT_ROW_INBOX_ACTIONS[inboxAction.kind].label}
            </Item>
            {inboxEntry ? null : <Separator />}
          </>
        ) : null}
        {inboxEntry && inboxContext ? (
          <>
            {buildInboxTriageItems(
              [Item, Separator, SubMenu],
              inboxEntry,
              inboxContext,
              { key: inboxEntry.key, hostId: LOCAL_SIDEBAR_HOST_ID, chatId: chat.id },
              inboxContext.dimmed,
              () => dispatchRef.current.markLocalChatReadForTriage(chat),
              dispatchRef.current.triageAct,
            )}
            <Separator />
          </>
        ) : null}
        <Item
          icon="pencil"
          disabled={renamingWithApple}
          onSelect={() => dispatchRef.current.openRename(chat)}
        >
          Rename
        </Item>
        {showAppleRename ? (
          <Item
            disabled={!appleRenameReady || anyRenamingWithApple}
            aria-label={
              renamingWithApple
                ? "Renaming with Apple"
                : appleRenameReady
                  ? "Rename with Apple"
                  : `Rename with Apple. ${appleRenameDetail}`
            }
            onSelect={() => dispatchRef.current.renameWithApple(chat)}
          >
            <span className="min-w-0 flex-1">
              {renamingWithApple ? "Renaming with Apple…" : "Rename with Apple"}
            </span>
            {!appleRenameReady ? (
              <span className="text-small text-tertiary">
                {foundationModelsLoading ? "Checking…" : "Unavailable"}
              </span>
            ) : null}
          </Item>
        ) : null}
        <Separator />
        <Item
          icon="trash"
          color="red"
          disabled={renamingWithApple}
          onSelect={() => dispatchRef.current.openDelete(chat)}
        >
          Delete
        </Item>
      </>
    ),
    [
      anyRenamingWithApple,
      appleRenameDetail,
      appleRenameReady,
      chat,
      dispatchRef,
      foundationModelsLoading,
      inboxAction,
      inboxContext,
      inboxEntry,
      renamingWithApple,
      showAppleRename,
    ],
  );
  const onPointerEnterOrFocus = React.useCallback(
    () => dispatchRef.current.prefetchChat(chat.id),
    [chat.id, dispatchRef],
  );
  const onOpen = React.useCallback(() => dispatchRef.current.openChat(chat), [chat, dispatchRef]);

  return (
    <ChatRow
      title={chat.title}
      titleContent={titleContent}
      status={status}
      selected={selected}
      indented={indented}
      {...(inboxParts ? { layout: "inbox" as const, inbox: inboxParts } : {})}
      icon={
        renamingWithApple ? (
          <Loader2
            className="size-4 motion-safe:animate-spin motion-reduce:animate-none"
            aria-hidden="true"
          />
        ) : undefined
      }
      busy={renamingWithApple}
      forkedFrom={forkedFrom}
      startedByChat={startedByChat}
      context={contextGlyphs}
      shortcutHint={shortcutHint}
      shortcutsRevealed={shortcutsRevealed}
      ariaKeyShortcuts={ariaKeyShortcuts}
      menu={menuItems}
      onMenuOpen={onMenuOpen}
      selectId={selectId}
      inSelection={inSelection}
      onPointerEnter={onPointerEnterOrFocus}
      onFocus={onPointerEnterOrFocus}
      onOpen={onOpen}
    />
  );
});

const RemoteSidebarChatRow = React.memo(function RemoteSidebarChatRow({
  chat,
  selected,
  indented,
  capabilitiesForHost,
  shortcutHint,
  shortcutsRevealed,
  ariaKeyShortcuts,
  hasHosts,
  inboxEntry,
  inboxContext,
  dispatchRef,
}: {
  chat: RemoteSidebarChat;
  selected: boolean;
  indented: boolean;
  capabilitiesForHost: ReadonlySet<HostChatCapability> | undefined;
  shortcutHint: string | undefined;
  shortcutsRevealed: boolean;
  ariaKeyShortcuts: string | undefined;
  hasHosts: boolean;
  inboxEntry?: InboxEntry;
  inboxContext?: InboxRowContext;
  dispatchRef: React.RefObject<SidebarRowDispatch>;
}) {
  const status = React.useMemo(
    () => ({ state: chat.rowState, unread: chat.unread, failed: chat.lastRunFailed }),
    [chat.lastRunFailed, chat.rowState, chat.unread],
  );
  const remote = React.useMemo(
    () => ({ hostLabel: chat.hostLabel, stale: chat.stale }),
    [chat.hostLabel, chat.stale],
  );
  const inboxParts = React.useMemo(
    () =>
      inboxEntry && inboxContext
        ? buildInboxRowParts(
            inboxEntry,
            inboxContext,
            () => dispatchRef.current.markRemoteChatRead(chat),
            hasHosts,
            capabilitiesForHost,
          )
        : undefined,
    [capabilitiesForHost, chat, dispatchRef, hasHosts, inboxContext, inboxEntry],
  );
  const actions = React.useMemo(
    () => remoteChatRowActions(chat, capabilitiesForHost ?? NO_REMOTE_CAPABILITIES),
    [capabilitiesForHost, chat],
  );
  const triageable = inboxEntry !== undefined && (capabilitiesForHost?.has("triage") ?? false);
  const menuItems = React.useMemo(
    () =>
      remoteChatRowMenu(actions, {
        ...(inboxParts ? { inboxAction: inboxParts.action ?? null } : {}),
        ...(triageable && inboxEntry && inboxContext
          ? {
              triage: (...parts: Parameters<ChatRowMenu>) =>
                buildInboxTriageItems(
                  parts,
                  inboxEntry,
                  inboxContext,
                  remoteTriageRow(chat),
                  chat.stale || inboxContext.dimmed,
                  capabilitiesForHost?.has("markRead")
                    ? () => dispatchRef.current.sendRemoteChatRead(chat)
                    : null,
                  dispatchRef.current.triageAct,
                ),
            }
          : {}),
        onOpen: () => dispatchRef.current.openRemoteChat(chat),
        onMarkRead: () => dispatchRef.current.markRemoteChatRead(chat),
        onRename: () =>
          dispatchRef.current.openRemoteRename(
            { hostId: chat.hostId, chatId: chat.chatId, hostLabel: chat.hostLabel },
            chat.title,
          ),
      }),
    [
      actions,
      capabilitiesForHost,
      chat,
      dispatchRef,
      inboxContext,
      inboxEntry,
      inboxParts,
      triageable,
    ],
  );
  const onOpen = React.useCallback(
    () => dispatchRef.current.openRemoteChat(chat),
    [chat, dispatchRef],
  );

  return (
    <ChatRow
      title={chat.title}
      status={status}
      selected={selected}
      indented={indented}
      remote={remote}
      {...(inboxParts ? { layout: "inbox" as const, inbox: inboxParts } : {})}
      shortcutHint={shortcutHint}
      shortcutsRevealed={shortcutsRevealed}
      ariaKeyShortcuts={ariaKeyShortcuts}
      menu={menuItems}
      onOpen={onOpen}
    />
  );
});

const BotInboxSidebarRow = React.memo(function BotInboxSidebarRow({
  entry,
  bot,
  working,
  lastReplyAt,
  hasHosts,
  shortcutHint,
  shortcutsRevealed,
  ariaKeyShortcuts,
  inboxContext,
  dispatchRef,
}: {
  entry: InboxEntry;
  bot: Extract<InboxEntry["source"], { kind: "bot" }>["bot"];
  working: boolean;
  lastReplyAt: number | null;
  hasHosts: boolean;
  shortcutHint: string | undefined;
  shortcutsRevealed: boolean;
  ariaKeyShortcuts: string | undefined;
  inboxContext: InboxRowContext;
  dispatchRef: React.RefObject<SidebarRowDispatch>;
}) {
  const status = React.useMemo(
    () => ({
      state: (entry.signals.rowState === "needs_input"
        ? "needs_input"
        : working
          ? "working"
          : "idle") as ChatRowState,
      unread: entry.signals.unread,
    }),
    [entry.signals.rowState, entry.signals.unread, working],
  );
  const inboxParts = React.useMemo(
    () => ({
      ...buildInboxRowParts(
        entry,
        inboxContext,
        () => dispatchRef.current.markBotReplySeen(bot.id, lastReplyAt),
        hasHosts,
      ),
      metaIcon: <AvatarFace avatar={bot.avatar} small />,
    }),
    [bot.avatar, bot.id, dispatchRef, entry, hasHosts, inboxContext, lastReplyAt],
  );
  const inboxAction = inboxParts.action;
  const menu = React.useMemo<ChatRowMenu | undefined>(
    () =>
      inboxAction
        ? (Item) => (
            <Item
              icon={CHAT_ROW_INBOX_ACTIONS[inboxAction.kind].menuIcon}
              onSelect={inboxAction.onSelect}
            >
              {CHAT_ROW_INBOX_ACTIONS[inboxAction.kind].label}
            </Item>
          )
        : undefined,
    [inboxAction],
  );
  const onOpen = React.useCallback(
    () => dispatchRef.current.openBotChat(bot.id),
    [bot.id, dispatchRef],
  );

  return (
    <ChatRow
      title={bot.name}
      status={status}
      selected={entry.signals.isOpen}
      layout="inbox"
      inbox={inboxParts}
      shortcutHint={shortcutHint}
      shortcutsRevealed={shortcutsRevealed}
      ariaKeyShortcuts={ariaKeyShortcuts}
      menu={menu}
      onOpen={onOpen}
    />
  );
});

const RemoteBotInboxSidebarRow = React.memo(function RemoteBotInboxSidebarRow({
  entry,
  botId,
  name,
  avatar,
  working,
  hasHosts,
  busy,
  shortcutHint,
  shortcutsRevealed,
  ariaKeyShortcuts,
  inboxContext,
  dispatchRef,
}: {
  entry: InboxEntry;
  botId: string;
  name: string;
  avatar: Extract<InboxEntry["source"], { kind: "remoteBot" }>["avatar"];
  working: boolean;
  hasHosts: boolean;
  busy: boolean;
  shortcutHint: string | undefined;
  shortcutsRevealed: boolean;
  ariaKeyShortcuts: string | undefined;
  inboxContext: InboxRowContext;
  dispatchRef: React.RefObject<SidebarRowDispatch>;
}) {
  const status = React.useMemo(
    () => ({
      state: (entry.signals.rowState === "needs_input"
        ? "needs_input"
        : working
          ? "working"
          : "idle") as ChatRowState,
      unread: entry.signals.unread,
      failed: entry.signals.failed,
    }),
    [entry.signals.failed, entry.signals.rowState, entry.signals.unread, working],
  );
  const remote = React.useMemo(
    () => ({ hostLabel: entry.hostLabel, stale: !entry.signals.hostOnline }),
    [entry.hostLabel, entry.signals.hostOnline],
  );
  const inboxParts = React.useMemo(
    () => ({
      ...buildInboxRowParts(entry, inboxContext, () => undefined, hasHosts),
      ...(avatar ? { metaIcon: <AvatarFace avatar={avatar} small /> } : {}),
    }),
    [avatar, entry, hasHosts, inboxContext],
  );
  const onOpen = React.useCallback(
    () => dispatchRef.current.openHostBot(entry.hostId, botId),
    [botId, dispatchRef, entry.hostId],
  );

  return (
    <ChatRow
      title={name}
      status={status}
      selected={entry.signals.isOpen}
      layout="inbox"
      remote={remote}
      inbox={inboxParts}
      shortcutHint={shortcutHint}
      shortcutsRevealed={shortcutsRevealed}
      ariaKeyShortcuts={ariaKeyShortcuts}
      busy={busy}
      onOpen={onOpen}
    />
  );
});

interface SidebarModalsContext {
  activeId: string | null | undefined;
  activeChatId: string | undefined;
  agentBusy: boolean;
  cancelAgent: (() => void) | undefined;
  gitOperationBusy: boolean;
  setGitOperationBusy: (busy: boolean) => void;
  editorState: FilesEditorState;
  workspaces: Workspace[];
  clearRowSelection: () => void;
  rovingRef: React.RefObject<HTMLDivElement | null>;
  enterWorkspace: (id: string, allowDirtyDiscard?: boolean) => Promise<boolean>;
  workspaceHiddenWithoutRemainingChats: (
    workspaceId: string,
    excludingChatIds: ReadonlySet<string>,
  ) => boolean;
  peerHostViews: PeerHostSidebarData["views"];
  remoteRowsRef: React.RefObject<ReturnType<typeof remoteSidebarRows>[]>;
  platform: ReturnType<typeof useAppCapabilities>["platform"];
  renamingWithAppleId: string | null;
  navigate: ReturnType<typeof useNavigate>;
}

interface SidebarModalsHandle {
  openRename: (chat: ChatMeta) => void;
  openRemoteRename: (target: RemoteRenameTarget, initialTitle: string) => void;
  openDelete: (chat: ChatMeta, returnTo: HTMLElement | null) => void;
  openBulkDelete: (targets: ChatMeta[]) => void;
  openDeleteWorktree: (workspace: Workspace) => void;
  openRemoveWorkspace: (workspace: Workspace) => void;
}

function SidebarRenameChatDialog({
  renaming,
  onClose,
}: {
  renaming: ChatMeta | null;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const [renameValue, setRenameValue] = React.useState("");

  React.useEffect(() => {
    if (renaming) setRenameValue(renaming.title);
  }, [renaming]);

  const commitRename = async () => {
    if (!renaming) return;
    const title = renameValue.trim();
    if (!title) return;
    await chatsApi.rename(renaming.id, title);
    await qc.invalidateQueries({ queryKey: queryKeys.chats });
    await qc.invalidateQueries({ queryKey: queryKeys.chat(renaming.id) });
    onClose();
  };

  return (
    <Dialog
      open={renaming !== null}
      onOpenChange={(open) => !open && onClose()}
      title="Rename chat"
      description="Choose the name shown for this conversation in the sidebar."
      confirmLabel="Save"
      confirmDisabled={!renameValue.trim()}
      onConfirm={commitRename}
    >
      <Input
        value={renameValue}
        onChange={(e) => setRenameValue(e.target.value)}
        placeholder="Chat name"
        autoFocus
      />
    </Dialog>
  );
}

function SidebarRemoteRenameChatDialog({
  state,
  contextRef,
  onClose,
}: {
  state: { target: RemoteRenameTarget; initialTitle: string } | null;
  contextRef: React.RefObject<SidebarModalsContext>;
  onClose: () => void;
}) {
  const [renameValue, setRenameValue] = React.useState("");
  const [remoteRenameBusy, setRemoteRenameBusy] = React.useState(false);

  React.useEffect(() => {
    if (state) setRenameValue(state.initialTitle);
  }, [state]);

  const commitRemoteRename = async () => {
    const target = state?.target;
    const title = renameValue.trim();
    if (!target || !title) return;
    const ctx = contextRef.current;
    const view = ctx.peerHostViews.get(target.hostId);
    if (!view) {
      onClose();
      toast.error(
        `${target.hostLabel} is no longer paired with this ${localComputerNoun(ctx.platform)}.`,
      );
      return;
    }
    const currentRevision = () =>
      ctx.remoteRowsRef.current
        .flatMap((rows) => rows.chats)
        .find((chat) => chat.hostId === target.hostId && chat.chatId === target.chatId)?.revision;
    const revision = currentRevision();
    if (!revision) {
      onClose();
      toast.error(`That chat is no longer on ${target.hostLabel}.`);
      return;
    }
    setRemoteRenameBusy(true);
    const adapter = new RemoteHostAdapter(view);
    try {
      await adapter.ready();
      try {
        // The host's feed broadcasts the new title; the row updates from it.
        await adapter.rename(target.chatId, { title, revision });
      } catch (error) {
        // The chat moved on the host since the row was read; one retry against its newer row.
        const newer = isRevisionConflict(error) ? currentRevision() : undefined;
        if (!newer || newer === revision) throw error;
        await adapter.rename(target.chatId, { title, revision: newer });
      }
      onClose();
    } catch (error) {
      toast.error(
        isRevisionConflict(error)
          ? `This chat changed on ${target.hostLabel}. Try again.`
          : error instanceof Error
            ? error.message
            : "Aiden could not rename that chat.",
      );
    } finally {
      adapter.dispose();
      setRemoteRenameBusy(false);
    }
  };

  return (
    <Dialog
      open={state !== null}
      onOpenChange={(open) => !open && !remoteRenameBusy && onClose()}
      title="Rename chat"
      description={
        state
          ? `Choose the name shown for this conversation on ${state.target.hostLabel}.`
          : undefined
      }
      confirmLabel="Save"
      confirmDisabled={!renameValue.trim() || remoteRenameBusy}
      busy={remoteRenameBusy}
      onConfirm={commitRemoteRename}
    >
      <Input
        value={renameValue}
        onChange={(e) => setRenameValue(e.target.value)}
        placeholder="Chat name"
        autoFocus
      />
    </Dialog>
  );
}

function SidebarDeleteChatDialog({
  deleting,
  deleteTaskNote,
  deleteRefusedDesignNote,
  deleteReturnRef,
  contextRef,
  onClose,
}: {
  deleting: ChatMeta | null;
  deleteTaskNote: string;
  deleteRefusedDesignNote: string | null;
  deleteReturnRef: React.RefObject<HTMLElement | null>;
  contextRef: React.RefObject<SidebarModalsContext>;
  onClose: () => void;
}) {
  const qc = useQueryClient();

  const commitDelete = async () => {
    if (!deleting) return;
    const ctx = contextRef.current;
    if (deleting.id === ctx.activeChatId && ctx.agentBusy) {
      ctx.cancelAgent?.();
    }
    const deletingWorkspaceId = persistedChatWorkspaceId(deleting.workspaceId);
    await chatsApi.remove(deleting.id);
    if (ctx.workspaceHiddenWithoutRemainingChats(deletingWorkspaceId, new Set([deleting.id]))) {
      discardRefusedDesignCanvas(deletingWorkspaceId);
    }
    await removeDeletedChatFromCache(qc, deleting.id);
    await qc.invalidateQueries({ queryKey: queryKeys.chats });
    if (deleting.id === ctx.activeChatId) void ctx.navigate({ to: "/" });
    onClose();
  };

  return (
    <AlertDialog
      open={deleting !== null}
      onOpenChange={(open) => !open && onClose()}
      title="Delete this chat?"
      description={
        deleting ? (
          <Text variant="small" color="secondary">
            “{deleting.title}” and its messages will be permanently removed.
            {deleteTaskNote ? ` ${deleteTaskNote}` : null}
            {deleteRefusedDesignNote ? ` ${deleteRefusedDesignNote}` : null}
          </Text>
        ) : null
      }
      confirmLabel="Delete"
      confirmVariant="destructive"
      returnFocus={() => deleteReturnRef.current}
      onConfirm={commitDelete}
    />
  );
}

function SidebarBulkDeleteChatsDialog({
  bulkDeleting,
  bulkDeleteTaskNote,
  bulkDeleteRefusedDesignNote,
  contextRef,
  onClose,
}: {
  bulkDeleting: ChatMeta[] | null;
  bulkDeleteTaskNote: string;
  bulkDeleteRefusedDesignNote: string | null;
  contextRef: React.RefObject<SidebarModalsContext>;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const [bulkDeleteBusy, setBulkDeleteBusy] = React.useState(false);
  const bulkDeleteReturnRef = React.useRef<HTMLElement | null>(null);

  // Deletes one by one with the same calls as a single Delete; a failure stops
  // there and leaves the rest selected. Focus goes to the row after the
  // selection once the dialog closes.
  const commitBulkDelete = async () => {
    const targets = bulkDeleting;
    if (!targets || bulkDeleteBusy) return;
    const ctx = contextRef.current;
    const ordered = targets.filter((chat) => chat.id !== ctx.renamingWithAppleId);
    const ids = new Set(ordered.map((chat) => chat.id));
    const container = ctx.rovingRef.current;
    if (container) {
      const rows = rovingItems(container);
      const removed = new Set(rows.filter((row) => ids.has(row.dataset.selectId ?? "")));
      bulkDeleteReturnRef.current = focusAfterRemoval(rows, removed, () => true);
    }
    setBulkDeleteBusy(true);
    const orderedById = new Map(ordered.map((chat) => [chat.id, chat] as const));
    const deletedIds = new Set<string>();
    const result = await runInOrder(
      ordered.map((chat) => chat.id),
      async (id) => {
        if (id === ctx.activeChatId && ctx.agentBusy) ctx.cancelAgent?.();
        await chatsApi.remove(id);
        deletedIds.add(id);
        const removedChat = orderedById.get(id);
        if (removedChat) {
          const wsId = persistedChatWorkspaceId(removedChat.workspaceId);
          if (ctx.workspaceHiddenWithoutRemainingChats(wsId, deletedIds)) {
            discardRefusedDesignCanvas(wsId);
          }
        }
        await removeDeletedChatFromCache(qc, id);
      },
    );
    if (result.error === null) ctx.clearRowSelection();
    else {
      toast.error(
        bulkFailureMessage(
          "Deleted",
          result,
          ordered.length,
          userFacingErrorMessage(result.error, "Aiden couldn't delete the rest."),
        ),
      );
    }
    await qc.invalidateQueries({ queryKey: queryKeys.chats });
    if (ctx.activeChatId && result.done.includes(ctx.activeChatId)) void ctx.navigate({ to: "/" });
    setBulkDeleteBusy(false);
    onClose();
  };

  return (
    <AlertDialog
      open={bulkDeleting !== null}
      onOpenChange={(open) => !open && !bulkDeleteBusy && onClose()}
      title={`Delete ${bulkDeleting?.length ?? 0} chats?`}
      description={
        <Text variant="small" color="secondary">
          These chats and their messages will be permanently removed.
          {bulkDeleteTaskNote ? ` ${bulkDeleteTaskNote}` : null}
          {bulkDeleteRefusedDesignNote ? ` ${bulkDeleteRefusedDesignNote}` : null}
        </Text>
      }
      confirmLabel={bulkDeleteBusy ? "Deleting…" : "Delete"}
      confirmVariant="destructive"
      busy={bulkDeleteBusy}
      keepOpenOnConfirm
      returnFocus={() => bulkDeleteReturnRef.current}
      onConfirm={commitBulkDelete}
    >
      <ul className="flex flex-col gap-1">
        {bulkDeleting?.map((chat) => (
          <li key={chat.id} className="truncate">
            {chat.title}
          </li>
        ))}
      </ul>
    </AlertDialog>
  );
}

function SidebarModals({
  contextRef,
  editorState,
  refusedDesignVersion,
  ref,
}: {
  contextRef: React.RefObject<SidebarModalsContext>;
  editorState: FilesEditorState;
  refusedDesignVersion: number;
  ref: React.Ref<SidebarModalsHandle>;
}) {
  const qc = useQueryClient();
  const [renaming, setRenaming] = React.useState<ChatMeta | null>(null);
  const [remoteRenameState, setRemoteRenameState] = React.useState<{
    target: RemoteRenameTarget;
    initialTitle: string;
  } | null>(null);
  const [deleting, setDeleting] = React.useState<ChatMeta | null>(null);
  const [bulkDeleting, setBulkDeleting] = React.useState<ChatMeta[] | null>(null);
  const [deletingWorktree, setDeletingWorktree] = React.useState<Workspace | null>(null);
  const [deletingWorktreeBusy, setDeletingWorktreeBusy] = React.useState(false);
  const [removingWorkspace, setRemovingWorkspace] = React.useState<Workspace | null>(null);
  const [removingWorkspaceBusy, setRemovingWorkspaceBusy] = React.useState(false);
  // The row a Delete from its menu returns focus to; it leaves once the chat
  // is gone and focus recovery moves on to the next row.
  const deleteReturnRef = React.useRef<HTMLElement | null>(null);
  const scheduledTasks = useScheduledTasks(Boolean(deleting || bulkDeleting));

  React.useImperativeHandle(
    ref,
    () => ({
      openRename: (chat) => setRenaming(chat),
      openRemoteRename: (target, initialTitle) => setRemoteRenameState({ target, initialTitle }),
      openDelete: (chat, returnTo) => {
        deleteReturnRef.current = returnTo;
        setDeleting(chat);
      },
      openBulkDelete: (targets) => setBulkDeleting(targets),
      openDeleteWorktree: (workspace) => setDeletingWorktree(workspace),
      openRemoveWorkspace: (workspace) => setRemovingWorkspace(workspace),
    }),
    [],
  );

  const deleteTaskNote = deleting ? chatDeleteTaskNote(scheduledTasks.data, [deleting.id]) : "";
  const bulkDeleteTaskNote = bulkDeleting
    ? chatDeleteTaskNote(
        scheduledTasks.data,
        bulkDeleting.map((chat) => chat.id),
      )
    : "";

  const deleteRefusedDesignNote = React.useMemo(() => {
    void refusedDesignVersion;
    if (!deleting) return null;
    const wsId = persistedChatWorkspaceId(deleting.workspaceId);
    if (
      !hasRefusedDesignCanvas(wsId) ||
      !contextRef.current.workspaceHiddenWithoutRemainingChats(wsId, new Set([deleting.id]))
    ) {
      return null;
    }
    return "Unsaved Design canvas edits that couldn't be saved will be discarded.";
  }, [contextRef, deleting, refusedDesignVersion]);

  const bulkDeleteRefusedDesignNote = React.useMemo(() => {
    void refusedDesignVersion;
    if (!bulkDeleting || bulkDeleting.length === 0) return null;
    const excluded = new Set(bulkDeleting.map((chat) => chat.id));
    const discards = bulkDeleting.some((chat) => {
      const wsId = persistedChatWorkspaceId(chat.workspaceId);
      return (
        hasRefusedDesignCanvas(wsId) &&
        contextRef.current.workspaceHiddenWithoutRemainingChats(wsId, excluded)
      );
    });
    return discards
      ? "Unsaved Design canvas edits that couldn't be saved will be discarded."
      : null;
  }, [bulkDeleting, contextRef, refusedDesignVersion]);

  const commitRemoveWorkspace = async () => {
    if (!removingWorkspace || removingWorkspaceBusy) return;
    const ctx = contextRef.current;
    const blocked = environmentWorkBlockedReason(
      { gitBusy: ctx.gitOperationBusy, saving: ctx.editorState.saving },
      "removing this workspace",
    );
    if (blocked) {
      toast.info(blocked);
      return;
    }
    const remaining = ctx.workspaces.filter((w) => w.id !== removingWorkspace.id);
    if (!remaining[0]) return;
    setRemovingWorkspaceBusy(true);
    try {
      if (removingWorkspace.id === ctx.activeId) {
        const switched = await ctx.enterWorkspace(remaining[0].id, true);
        if (!switched) return;
      }
      await workspacesApi.remove(removingWorkspace.id);
      discardRefusedDesignCanvas(removingWorkspace.id);
      await qc.invalidateQueries({ queryKey: queryKeys.workspaces });
      setRemovingWorkspace(null);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't remove that workspace.");
    } finally {
      setRemovingWorkspaceBusy(false);
    }
  };

  const commitDeleteWorktree = async () => {
    const target = deletingWorktree;
    if (!target || deletingWorktreeBusy) return;
    const ctx = contextRef.current;
    const blocked = environmentWorkBlockedReason(
      { gitBusy: ctx.gitOperationBusy, saving: ctx.editorState.saving },
      "deleting this worktree",
    );
    if (blocked) {
      toast.info(blocked);
      return;
    }
    const remaining = ctx.workspaces.filter((workspace) => workspace.id !== target.id);
    if (!remaining[0]) return;
    setDeletingWorktreeBusy(true);
    let gitBusy = false;
    try {
      if (target.id === ctx.activeId) {
        if (ctx.agentBusy) ctx.cancelAgent?.();
        const switched = await ctx.enterWorkspace(remaining[0].id, true);
        if (!switched) return;
      }
      ctx.setGitOperationBusy(true);
      gitBusy = true;
      const result = await gitApi.deleteManagedWorktree(target.id);
      discardRefusedDesignCanvas(target.id);
      await qc.invalidateQueries({ queryKey: queryKeys.workspaces });
      setDeletingWorktree(null);
      toast.success(
        result.branchDeleted
          ? "Worktree and unchanged branch deleted."
          : "Worktree deleted; branch kept.",
      );
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't delete that worktree.");
    } finally {
      if (gitBusy) ctx.setGitOperationBusy(false);
      setDeletingWorktreeBusy(false);
    }
  };

  return (
    <>
      <SidebarRenameChatDialog renaming={renaming} onClose={() => setRenaming(null)} />
      <SidebarRemoteRenameChatDialog
        state={remoteRenameState}
        contextRef={contextRef}
        onClose={() => setRemoteRenameState(null)}
      />
      <SidebarDeleteChatDialog
        deleting={deleting}
        deleteTaskNote={deleteTaskNote}
        deleteRefusedDesignNote={deleteRefusedDesignNote}
        deleteReturnRef={deleteReturnRef}
        contextRef={contextRef}
        onClose={() => setDeleting(null)}
      />
      <SidebarBulkDeleteChatsDialog
        bulkDeleting={bulkDeleting}
        bulkDeleteTaskNote={bulkDeleteTaskNote}
        bulkDeleteRefusedDesignNote={bulkDeleteRefusedDesignNote}
        contextRef={contextRef}
        onClose={() => setBulkDeleting(null)}
      />

      <AlertDialog
        open={deletingWorktree !== null}
        onOpenChange={(open) => !open && !deletingWorktreeBusy && setDeletingWorktree(null)}
        title="Delete this worktree?"
        description={
          deletingWorktree ? (
            <Text variant="small" color="secondary">
              The clean checkout for “{deletingWorktree.name}” will be removed. Its branch is
              deleted only if it has no commits beyond where Aiden created it. Chats stay on disk.
              Dirty worktrees are refused. Target:{" "}
              {deletingWorktree.folderPath ?? deletingWorktree.name}.
              {editorState.workspaceId === deletingWorktree.id && editorState.dirty
                ? ` The unsaved edit to ${editorState.path ?? "the open file"} will be discarded.`
                : ""}
              {refusedDesignVersion >= 0 && hasRefusedDesignCanvas(deletingWorktree.id)
                ? " Unsaved Design canvas edits that couldn't be saved will be discarded."
                : ""}
            </Text>
          ) : null
        }
        confirmLabel={deletingWorktreeBusy ? "Deleting…" : "Delete worktree"}
        confirmVariant="destructive"
        busy={deletingWorktreeBusy}
        keepOpenOnConfirm
        onConfirm={commitDeleteWorktree}
      />

      <AlertDialog
        open={removingWorkspace !== null}
        onOpenChange={(open) => !open && !removingWorkspaceBusy && setRemovingWorkspace(null)}
        title="Remove this workspace?"
        description={
          removingWorkspace ? (
            <Text variant="small" color="secondary">
              “{removingWorkspace.name}” will be removed. Its chats stay on disk but won’t be
              listed. The folder itself is not touched. Target:{" "}
              {removingWorkspace.folderPath ?? removingWorkspace.name}.
              {editorState.workspaceId === removingWorkspace.id && editorState.dirty
                ? ` The unsaved edit to ${editorState.path ?? "the open file"} will be discarded.`
                : ""}
              {refusedDesignVersion >= 0 && hasRefusedDesignCanvas(removingWorkspace.id)
                ? " Unsaved Design canvas edits that couldn't be saved will be discarded."
                : ""}
            </Text>
          ) : null
        }
        confirmLabel={removingWorkspaceBusy ? "Removing…" : "Remove"}
        confirmVariant="destructive"
        busy={removingWorkspaceBusy}
        keepOpenOnConfirm
        onConfirm={commitRemoveWorkspace}
      />
    </>
  );
}

/**
 * On any Bots page the sidebar lists only Bots (spec §9); everywhere else it is
 * the workspace outline. With the Inbox as the view, a Bot opened from the
 * Inbox keeps the Inbox (it owns ⌘1–9 there), and the Bot list shows on the
 * history entries where the person asked for it (the Bots nav entry,
 * `bots.open`, All Bots) until they leave Bots. Only one of the two sidebars
 * mounts, so only one registers the jump shortcuts.
 */
export function ChatSidebar(props: ChatSidebarProps) {
  const capabilities = useAppCapabilities();
  const { view } = useSidebarView();
  const inboxView = view === "inbox";
  const showsBotList = useRouterState({
    select: (state) => sidebarShowsBotList(state.location, inboxView),
  });
  // Paired hosts' rows stay live whichever list shows: the Bot list and a
  // paired Mac's Bot chat read the same host caches this keeps current.
  const peerHosts = usePeerHostSidebar();
  return capabilities.bots && showsBotList ? (
    <BotSidebar />
  ) : (
    <WorkspaceChatSidebar {...props} peerHosts={peerHosts} />
  );
}

function WorkspaceChatSidebar({
  peerHosts,
  activeChatId,
  activeRemoteChat = null,
  titleReveal,
  scopeWorkspaceId = null,
  onClearScope,
  restorableScopeWorkspaceId = null,
  onRestoreScope,
}: ChatSidebarProps & { peerHosts: PeerHostSidebarData }) {
  const pathPreferences = useWorkspacePathPreferences();
  const navigate = useNavigate();
  const capabilities = useAppCapabilities();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const qc = useQueryClient();
  const { workspaces, activeId, select, isReady: workspaceRegistryReady } = useActiveWorkspace();
  const environmentGuards = useEnvironmentGuards();
  const environmentActions = useEnvironmentActions();
  const chatActivity = useChatActivityState();
  const readMarkers = useChatReadMarkers();
  const appendReconciliationRequired = useAppendReconciliationRequired();
  const chats = useAllRegularChats(workspaces.length > 0);
  const newChat = useNewChatActions();
  // The open, unsent draft shows as an italic "New chat" row under its
  // workspace, and follows the draft if its workspace changes.
  const chatDrafts = React.useSyncExternalStore(subscribeChatDrafts, listChatDrafts);
  const openDraft = chatDrafts.find((draft) => draft.chat.id === activeChatId);
  const draftWorkspaceId = openDraft?.chat.workspaceId;
  const chatTitlesById = React.useMemo(
    () => new Map((chats.data ?? []).map((chat) => [chat.id, chat.title])),
    [chats.data],
  );
  // A Bot that started a chat is named by the Bot list (docs/bots-start-chats.md).
  const botStartedChats = (chats.data ?? []).some((chat) => chat.startedBy?.kind === "bot");
  const bots = useBots(false, botStartedChats);
  const leadNames = React.useMemo<ChatLeadNames>(() => {
    const botNames = new Map((bots.data ?? []).map((bot) => [bot.id, bot.name]));
    return { chatTitle: (id) => chatTitlesById.get(id), botName: (id) => botNames.get(id) };
  }, [bots.data, chatTitlesById]);
  const workspacesById = React.useMemo(() => indexWorkspacesById(workspaces), [workspaces]);
  const [hasOpenedChatMenu, setHasOpenedChatMenu] = React.useState(false);
  const handleChatMenuOpen = React.useCallback(() => {
    setHasOpenedChatMenu(true);
  }, []);
  const foundationModels = useFoundationModelsConnection(
    capabilities.appleFoundationModels && hasOpenedChatMenu,
  );
  const [search, setSearch] = React.useState("");
  const initialPreferences = React.useMemo(readSidebarPreferences, []);
  const { view, setView } = useSidebarView();
  const [chatSort, setChatSort] = React.useState<SidebarChatSort>(initialPreferences.chatSort);
  const [projectSort, setProjectSort] = React.useState<SidebarProjectSort>(
    initialPreferences.projectSort,
  );
  const [projectOrder, setProjectOrder] = React.useState<string[]>(initialPreferences.projectOrder);
  const [draggedProjectKey, setDraggedProjectKey] = React.useState<string | null>(null);
  const [projectDropTarget, setProjectDropTarget] = React.useState<{
    key: string;
    placement: "before" | "after";
  } | null>(null);
  const [expandedWorkspaceIds, setExpandedWorkspaceIds] = React.useState(
    () => new Set(initialPreferences.expandedWorkspaceIds),
  );
  const sidebarChatIds = React.useMemo(
    () =>
      sidebarPullRequestChatIds(
        chats.data ?? [],
        expandedWorkspaceIds,
        MAX_SIDEBAR_PULL_REQUEST_CHATS,
      ),
    [chats.data, expandedWorkspaceIds],
  );
  const sidebarPullRequestsQuery = useSidebarChatPullRequests(sidebarChatIds);
  const sidebarPullRequests = sidebarPullRequestsQuery.data?.rows ?? EMPTY_PULL_REQUESTS;
  // Only chats the bulk read actually asked about have known dismissals; a
  // missing entry for any other chat is not proof that nothing was unlinked.
  const sidebarPullRequestsKnown = React.useMemo(
    () => new Set(sidebarPullRequestsQuery.data?.chatIds ?? []),
    [sidebarPullRequestsQuery.data?.chatIds],
  );
  const [fullyRevealedWorkspaceIds, setFullyRevealedWorkspaceIds] = React.useState(
    () => new Set<string>(),
  );
  // Paired-host groups are keyed by their host-qualified project key and stay in memory.
  const [expandedRemoteKeys, setExpandedRemoteKeys] = React.useState(() => new Set<string>());
  const [revealedRemoteKeys, setRevealedRemoteKeys] = React.useState(() => new Set<string>());
  const [machineFilter, setMachineFilter] = React.useState<SidebarMachineFilter>(
    initialPreferences.machineFilter,
  );
  const [projectGrouping, setProjectGrouping] = React.useState<SidebarProjectGrouping>(
    initialPreferences.projectGrouping,
  );
  const hasHosts = peerHosts.hosts.length > 0;
  const remoteCapabilities = React.useMemo(
    () =>
      new Map(
        [...peerHosts.views].map(
          ([hostId, view]) => [hostId, remoteHostCapabilities(view)] as const,
        ),
      ),
    [peerHosts.views],
  );
  const shownMachines = effectiveMachineFilter(machineFilter, peerHosts.hosts);
  const initializedExpansionRef = React.useRef(false);
  const [renamingWithAppleId, setRenamingWithAppleId] = React.useState<string | null>(null);
  const modalsRef = React.useRef<SidebarModalsHandle>(null);
  const workspaceNameMap = React.useMemo(() => workspaceDisplayNameMap(workspaces), [workspaces]);
  const refusedDesignVersion = React.useSyncExternalStore(
    subscribeRefusedDesignCanvas,
    getRefusedDesignCanvasVersion,
  );

  const searching = Boolean(search.trim());
  const sidebarProjects = React.useMemo(() => localSidebarProjects(workspaces), [workspaces]);
  const sidebarChats = React.useMemo(
    () => localSidebarChats(workspaces, chats.data ?? []),
    [chats.data, workspaces],
  );
  const scope = React.useMemo(
    () => scopedLocalSidebar(scopeWorkspaceId, workspaces, sidebarProjects, sidebarChats),
    [scopeWorkspaceId, sidebarChats, sidebarProjects, workspaces],
  );
  // A scope with nothing in it right now (still loading, its last chat
  // archived, or the workspace removed) shows the full list without ending the
  // scope, so it comes back as soon as the workspace has chats again.
  // A scoped sidebar is one project's chats, whatever view the person keeps.
  const shownView: SidebarView = scope ? "projects" : view;
  const workspaceIds = React.useMemo(
    () => workspaces.map((workspace) => workspace.id),
    [workspaces],
  );
  const localRepositories = useLocalRepositoryIdentities(
    workspaceIds,
    hasHosts && projectGrouping !== "separate",
  );
  const remoteRows = React.useMemo(
    () =>
      peerHosts.hosts.map((host) =>
        remoteSidebarRows(
          host,
          peerHosts.feeds.get(host.id),
          (hostId, chatId) =>
            activeRemoteChat?.hostId === hostId && activeRemoteChat.chatId === chatId,
        ),
      ),
    [activeRemoteChat, peerHosts.feeds, peerHosts.hosts],
  );
  // Each paired host's reported triage, so this device's optimistic writes give
  // way once the host's summaries catch up.
  const remoteTriageReported = React.useMemo(() => {
    const reported = new Map<string, ChatTriageEntry>();
    for (const rows of remoteRows) {
      for (const chat of rows.chats) if (chat.triage) reported.set(chat.key, chat.triage);
    }
    return reported;
  }, [remoteRows]);
  const inboxViewRef = React.useRef<InboxViewHandle>(null);
  const restoreInboxRows = React.useCallback(
    (keys: readonly string[]) => inboxViewRef.current?.touch(keys),
    [],
  );
  const triage = useInboxTriage({
    views: peerHosts.views,
    reported: remoteTriageReported,
    onRestore: restoreInboxRows,
  });
  // Read by an in-flight remote rename, which outlives the render that started it.
  const remoteRowsRef = React.useRef(remoteRows);
  remoteRowsRef.current = remoteRows;
  const combined = React.useMemo(
    () =>
      shownView === "inbox"
        ? EMPTY_COMBINED_SIDEBAR
        : combineSidebarRows({
            local: scope
              ? { projects: [scope.project], chats: scope.chats }
              : { projects: sidebarProjects, chats: sidebarChats },
            // A scope is a project on this Mac, so paired hosts' rows stay out of it.
            remote: scope ? [] : remoteRows,
            hosts: peerHosts.hosts,
            filter: shownMachines,
            grouping: projectGrouping,
            localRepository: (project) => localRepositories.get(project.workspace.id) ?? null,
          }),
    [
      localRepositories,
      peerHosts.hosts,
      projectGrouping,
      remoteRows,
      scope,
      shownMachines,
      shownView,
      sidebarChats,
      sidebarProjects,
    ],
  );
  const organized = React.useMemo(
    () =>
      shownView === "inbox"
        ? EMPTY_ORGANIZED_SIDEBAR
        : organizeSidebar<SidebarEntry, SidebarRow>({
            projects: combined.projects,
            chats: combined.chats,
            search,
            view: shownView,
            chatSort,
            projectSort,
            projectOrder,
            now: Date.now(),
            includeProjectGroups: shownView === "projects",
          }),
    [chatSort, combined, projectOrder, projectSort, search, shownView],
  );
  const chatViewTitle = view === "inbox" ? "Inbox" : "Recents";
  const inboxActive = shownView === "inbox";
  // Local waits, prompt times and request text. Change events (activity, and
  // anything that invalidates the chat list) refetch it; nothing polls.
  // The request names its ids by count and hash, and the query function sends
  // exactly those ids, so a response always answers the key it is cached under.
  const pendingAttentionReq = React.useMemo(
    () =>
      pendingAttentionRequest(chats.data ?? [], [
        chatActivity.approvalChatIds,
        chatActivity.inputChatIds,
        chatActivity.activeChatIds,
      ]),
    [
      chats.data,
      chatActivity.activeChatIds,
      chatActivity.approvalChatIds,
      chatActivity.inputChatIds,
    ],
  );
  const pendingAttention = useQuery({
    queryKey: [
      ...queryKeys.pendingAttention,
      chatActivity.revision,
      chats.dataUpdatedAt,
      pendingAttentionReq.key,
    ],
    queryFn: () => chatsApi.pendingAttention([...pendingAttentionReq.ids]),
    enabled: inboxActive && pendingAttentionReq.ids.length > 0,
    placeholderData: keepPreviousData,
  });
  // This Mac's Bots join the Inbox when they need the person or have an unread
  // reply. Their unread comes from the Bots sidebar's own record, not chat read markers.
  const inboxBotsShown = inboxActive && capabilities.bots;
  // Both read nothing, and the preferences re-render nothing, until then.
  const botRows = useBotRows({ enabled: inboxBotsShown });
  const botPreferences = useBotSidebarPreferencesWhen(inboxBotsShown);
  const openBotId = capabilities.bots ? botRouteBotId(pathname) : null;
  // Every Bot, listed or not: a Bot that stops qualifying while the list holds
  // it (a freeze, the Needs you linger) still exists and shows its live state.
  const botInbox = React.useMemo(
    () =>
      inboxBotsShown && botPreferences
        ? botInboxRows({
            bots: botRows.rows,
            openBotId,
            unread: (botId, lastReplyAt) => isBotUnread(botPreferences, botId, lastReplyAt),
            platform: capabilities.platform,
          })
        : { listed: [], unlisted: [] },
    [botPreferences, botRows.rows, capabilities.platform, inboxBotsShown, openBotId],
  );
  // Paired hosts' Bots join while their host says they need the person or failed (revision 50).
  const openRemoteBotKey = hostBotChatRouteKey(pathname);
  const { open: openHostBot, opening: openingHostBot } = useRemoteBots();
  const remoteBotInbox = React.useMemo(
    () =>
      inboxActive
        ? remoteBotInboxRows({
            hosts: peerHosts.hosts,
            feeds: peerHosts.feeds,
            openKey: openRemoteBotKey,
          })
        : { listed: [], unlisted: [] },
    [inboxActive, openRemoteBotKey, peerHosts.feeds, peerHosts.hosts],
  );
  const rawInboxEntries = React.useMemo(() => {
    if (!inboxActive) return [];
    const pending = new Map(
      (pendingAttention.data ?? []).map((item) => [item.chatId, item] as const),
    );
    return [
      ...localInboxEntries({
        chats: chats.data ?? [],
        workspaces,
        activeChatId,
        rowState: (chatId) =>
          chatRowStateFor(
            chatActivity,
            chatId,
            chatId === activeChatId && environmentGuards.agentBusy,
          ),
        unread: (chat) =>
          chat.id !== activeChatId &&
          isChatUnread(chat.lastAssistantAt, readMarkers, chat.id, chat.lastAssistantSequence),
        pending,
        triage: (chatId) =>
          triage.entryFor({
            key: projectOrderKey(LOCAL_SIDEBAR_HOST_ID, chatId),
            hostId: LOCAL_SIDEBAR_HOST_ID,
            chatId,
          }),
        platform: capabilities.platform,
      }),
      ...remoteInboxEntries(
        remoteRows,
        peerHosts.hosts,
        (hostId, chatId) =>
          activeRemoteChat?.hostId === hostId && activeRemoteChat.chatId === chatId,
        (chat) => triage.entryFor(remoteTriageRow(chat)),
      ),
      ...botInbox.listed,
      ...remoteBotInbox.listed,
    ];
  }, [
    activeChatId,
    activeRemoteChat,
    botInbox.listed,
    remoteBotInbox.listed,
    capabilities.platform,
    chatActivity,
    chats.data,
    environmentGuards.agentBusy,
    inboxActive,
    peerHosts.hosts,
    pendingAttention.data,
    readMarkers,
    remoteRows,
    triage,
    workspaces,
  ]);
  // A read sent with Mark done or Snooze counts at once (see `withInboxReadsPending`).
  const allInboxEntries = React.useMemo(
    () => withInboxReadsPending(rawInboxEntries, triage.readsPending),
    [rawInboxEntries, triage.readsPending],
  );
  const { readsPending: inboxReadsPending, settleReads: settleInboxReadsPending } = triage;
  React.useEffect(() => {
    if (!inboxActive) return;
    const settled = settledInboxReads(inboxReadsPending, rawInboxEntries);
    if (settled.length > 0) settleInboxReadsPending(settled);
  }, [inboxActive, inboxReadsPending, rawInboxEntries, settleInboxReadsPending]);
  const inboxEntries = React.useMemo(
    () => filterInboxEntries(allInboxEntries, { search, machineFilter: shownMachines }),
    [allInboxEntries, search, shownMachines],
  );
  const inboxPresent = React.useMemo(
    () =>
      new Set(
        [...allInboxEntries, ...botInbox.unlisted, ...remoteBotInbox.unlisted].map(
          (entry) => entry.key,
        ),
      ),
    [allInboxEntries, botInbox.unlisted, remoteBotInbox.unlisted],
  );
  const inboxUnlisted = React.useMemo(
    () =>
      new Map(
        [...botInbox.unlisted, ...remoteBotInbox.unlisted].map(
          (entry) => [entry.key, entry] as const,
        ),
      ),
    [botInbox.unlisted, remoteBotInbox.unlisted],
  );
  const inboxEntriesByKey = React.useMemo(
    () => new Map(inboxEntries.map((entry) => [entry.key, entry] as const)),
    [inboxEntries],
  );
  const openRemoteBot = openRemoteBotKey
    ? remoteBotInbox.listed.find((entry) => entry.signals.isOpen)
    : undefined;
  const activeInboxKey = openBotId
    ? botInboxKey(openBotId)
    : openRemoteBot
      ? openRemoteBot.key
      : activeRemoteChat
        ? projectOrderKey(activeRemoteChat.hostId, activeRemoteChat.chatId)
        : activeChatId
          ? projectOrderKey(LOCAL_SIDEBAR_HOST_ID, activeChatId)
          : null;
  // The Inbox reports its visible rows in on-screen (frozen) order.
  const [inboxShortcutKeys, setInboxShortcutKeys] = React.useState<readonly string[]>([]);
  // Keep the same array when the order didn't change, so the sidebar doesn't re-render for nothing.
  const updateInboxShortcutKeys = React.useCallback((keys: readonly string[]) => {
    setInboxShortcutKeys((current) =>
      current.length === keys.length && current.every((key, index) => key === keys[index])
        ? current
        : keys,
    );
  }, []);
  const inboxShortcutNumbers = React.useMemo(
    () =>
      new Map(
        inboxShortcutKeys
          .slice(0, INBOX_SHORTCUT_LIMIT)
          .map((key, index) => [key, index + 1] as const),
      ),
    [inboxShortcutKeys],
  );
  const manualReorderEnabled =
    !scope && view === "projects" && projectSort === "manual" && !searching;
  const displayOptions = React.useMemo(
    () => ({
      search,
      // The scoped project shows every chat, with no folder row to open.
      isExpanded: ({ key, primary }: SidebarEntry) =>
        key === scope?.project.key ||
        (isRemoteSidebarProject(primary)
          ? expandedRemoteKeys.has(key)
          : expandedWorkspaceIds.has(primary.workspace.id)),
      isFullyRevealed: ({ key, primary }: SidebarEntry) =>
        key === scope?.project.key ||
        (isRemoteSidebarProject(primary)
          ? revealedRemoteKeys.has(key)
          : fullyRevealedWorkspaceIds.has(primary.workspace.id)),
      collapsedChatLimit: COLLAPSED_WORKSPACE_CHAT_LIMIT,
    }),
    [
      expandedRemoteKeys,
      expandedWorkspaceIds,
      fullyRevealedWorkspaceIds,
      revealedRemoteKeys,
      scope,
      search,
    ],
  );
  // The chat list takes one Tab stop; arrow keys move between its rows. The
  // region spans the Inbox's Working shelf, which sits below the scrolling list.
  const rovingRef = React.useRef<HTMLDivElement>(null);
  useRovingRows(rovingRef);
  // This Mac's chat rows can be selected together outside the Inbox, which has its own triage.
  const rowSelection = useRowSelection(rovingRef, {
    enabled: !inboxActive,
    platform: capabilities.platform,
  });
  const [inboxShelfHost, setInboxShelfHost] = React.useState<HTMLDivElement | null>(null);
  // Jump shortcuts and previous/next cover this Mac's chats only.
  const shortcutGroups = React.useMemo(
    () =>
      displayedSidebarChats(organized, shownView, displayOptions).map((section) => ({
        chats: section.chats.flatMap((summary) =>
          isRemoteSidebarChat(summary) ? [] : [summary.chat],
        ),
      })),
    [displayOptions, organized, shownView],
  );
  const shortcutAssignments = React.useMemo(
    () => createSidebarChatShortcutAssignments(shortcutGroups),
    [shortcutGroups],
  );
  const orderedChats = React.useMemo(
    () => shortcutGroups.flatMap((group) => group.chats),
    [shortcutGroups],
  );
  const chatNavigationTargets = React.useMemo(
    () => sidebarChatNavigationTargets(orderedChats, activeChatId),
    [activeChatId, orderedChats],
  );
  const { binding: commandBinding, execute, register: registerCommand } = useCommandActions();
  const chatJumpBindings = Array.from({ length: 9 }, (_, index) =>
    commandBinding(`chat.jump.${index + 1}` as CommandId),
  );
  const revealModifierSets = chatShortcutRevealModifierSets(chatJumpBindings);
  const chatShortcutsVisible = useHeldModifierReveal(
    revealModifierSets,
    COMMAND_CHAT_SHORTCUT_REVEAL_MS,
  );
  const shortcutNumberByChatId = React.useMemo(
    () => new Map(shortcutAssignments.map(({ chat, number }) => [chat.id, number])),
    [shortcutAssignments],
  );
  const appleRenameReady = foundationModels.data?.state === "ready";
  const appleRenameDetail = foundationModels.isLoading
    ? "Checking Apple Foundation Models availability."
    : (foundationModels.data?.detail ?? "Apple Foundation Models are unavailable.");
  const workspaceActionBlocked =
    environmentGuards.editorState.saving || environmentGuards.gitOperationBusy;
  const workspaceSwitchBlocked = workspaceActionBlocked || environmentGuards.editorState.dirty;
  const settingsBlockedReason = environmentWorkBlockedReason({
    gitBusy: environmentGuards.gitOperationBusy,
    saving: environmentGuards.editorState.saving,
    dirty: environmentGuards.editorState.dirty,
  });
  const updateRestartBlockedReason = environmentWorkBlockedReason(
    { gitBusy: environmentGuards.gitOperationBusy, saving: environmentGuards.editorState.saving },
    "restarting",
  );
  const openChat = React.useCallback(
    async (chat: ChatMeta | null | undefined) => {
      if (!chat) return;
      if (settingsBlockedReason) {
        toast.info(settingsBlockedReason);
        return;
      }
      const targetWorkspaceId = chat.workspaceId;
      const previousWorkspaceId = activeId;
      // The Assistant and Scheduled chats have no workspace in the registry.
      if (
        targetWorkspaceId &&
        targetWorkspaceId !== activeId &&
        workspacesById.has(targetWorkspaceId)
      ) {
        if (environmentGuards.agentBusy) environmentGuards.cancelAgent?.();
        select(targetWorkspaceId);
      }
      try {
        await navigate({ to: "/chat/$chatId", params: { chatId: chat.id } });
      } catch (error) {
        if (previousWorkspaceId && targetWorkspaceId !== previousWorkspaceId) {
          select(previousWorkspaceId);
        }
        toast.error(error instanceof Error ? error.message : "Aiden could not open that chat.");
      }
    },
    [
      activeId,
      environmentGuards.agentBusy,
      environmentGuards.cancelAgent,
      navigate,
      select,
      settingsBlockedReason,
      workspacesById,
    ],
  );
  const openRemoteSettings = React.useCallback(() => {
    if (settingsBlockedReason) {
      toast.info(settingsBlockedReason);
      return;
    }
    void navigate({ to: "/settings", search: { section: "remoteAccess" } });
  }, [navigate, settingsBlockedReason]);
  const openPeerHostSettings = React.useCallback(() => {
    if (settingsBlockedReason) {
      toast.info(settingsBlockedReason);
      return;
    }
    void navigate({ to: "/settings", search: { section: "peerHosts" } });
  }, [navigate, settingsBlockedReason]);
  const openRemoteChat = React.useCallback(
    async (chat: RemoteSidebarChat) => {
      if (settingsBlockedReason) {
        toast.info(settingsBlockedReason);
        return;
      }
      try {
        await navigate({
          to: "/host/$hostId/chat/$chatId",
          params: { hostId: chat.hostId, chatId: chat.chatId },
        });
      } catch (error) {
        toast.error(error instanceof Error ? error.message : "Aiden could not open that chat.");
      }
    },
    [navigate, settingsBlockedReason],
  );
  const openSidebarChat = React.useCallback(
    (summary: SidebarRow | undefined) => {
      if (!summary) return;
      if (isRemoteSidebarChat(summary)) void openRemoteChat(summary);
      else void openChat(summary.chat);
    },
    [openChat, openRemoteChat],
  );
  // Rejects with a message for the person when the host doesn't take the read.
  const sendRemoteChatRead = React.useCallback(
    async (chat: RemoteSidebarChat) => {
      const view = peerHosts.views.get(chat.hostId);
      if (!view) throw new Error("That computer is no longer paired with this one.");
      const adapter = new RemoteHostAdapter(view);
      try {
        await adapter.ready();
        const result = await adapter.markSummaryRead(
          chat.chatId,
          chat.lastAssistantMessageId,
          chat.revision,
        );
        if (!result.ok) throw new Error(result.error.message || MARK_READ_FAILED);
      } finally {
        adapter.dispose();
      }
    },
    [peerHosts.views],
  );
  const markRemoteChatRead = React.useCallback(
    async (chat: RemoteSidebarChat) => {
      try {
        await sendRemoteChatRead(chat);
      } catch (error) {
        toast.error(userFacingErrorMessage(error, MARK_READ_FAILED));
      }
    },
    [sendRemoteChatRead],
  );
  const reconnectHost = React.useCallback(async (hostId: string) => {
    try {
      await peerHostsApi.reconnect(hostId);
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : "Aiden could not reconnect to that computer.",
      );
    }
  }, []);

  // A draft opened from anywhere (⌘N, the palette) shows its row expanded.
  React.useEffect(() => {
    if (!draftWorkspaceId) return;
    setExpandedWorkspaceIds((current) =>
      current.has(draftWorkspaceId) ? current : new Set(current).add(draftWorkspaceId),
    );
  }, [draftWorkspaceId]);

  React.useEffect(() => {
    if (!activeId || initializedExpansionRef.current) return;
    initializedExpansionRef.current = true;
    setExpandedWorkspaceIds((current) => new Set(current).add(activeId));
  }, [activeId]);

  React.useEffect(() => {
    if (!workspaceRegistryReady) return;
    const valid = new Set(workspaces.map((workspace) => workspace.id));
    setExpandedWorkspaceIds((current) => {
      const next = new Set([...current].filter((id) => valid.has(id)));
      return next.size === current.size ? current : next;
    });
    setFullyRevealedWorkspaceIds((current) => {
      const next = new Set([...current].filter((id) => valid.has(id)));
      return next.size === current.size ? current : next;
    });
  }, [workspaceRegistryReady, workspaces]);

  // Writes only the fields this window changed, so another window's change to a
  // different field survives. The view writes itself through `useSidebarView`.
  const writtenPreferences = React.useRef<Partial<SidebarPreferences>>(initialPreferences);
  // Another window's write replaces this window's copies of the fields it
  // changed, so a later local change (a drag, a collapse) merges into it rather
  // than restoring old values. Fields it left alone keep any local edit still
  // waiting to render.
  useSidebarPreferencesFromOtherWindows((stored) => {
    const written = writtenPreferences.current;
    const changed = (field: SyncedSidebarField) =>
      JSON.stringify(stored[field]) !== JSON.stringify(written[field]);
    const adopted: Partial<SidebarPreferences> = {};
    if (changed("chatSort")) {
      adopted.chatSort = stored.chatSort;
      setChatSort(stored.chatSort);
    }
    if (changed("projectSort")) {
      adopted.projectSort = stored.projectSort;
      setProjectSort(stored.projectSort);
    }
    if (changed("projectOrder")) {
      adopted.projectOrder = stored.projectOrder;
      setProjectOrder(stored.projectOrder);
    }
    if (changed("expandedWorkspaceIds")) {
      adopted.expandedWorkspaceIds = stored.expandedWorkspaceIds;
      setExpandedWorkspaceIds(new Set(stored.expandedWorkspaceIds));
    }
    if (changed("machineFilter")) {
      adopted.machineFilter = stored.machineFilter;
      setMachineFilter(stored.machineFilter);
    }
    if (changed("projectGrouping")) {
      adopted.projectGrouping = stored.projectGrouping;
      setProjectGrouping(stored.projectGrouping);
    }
    writtenPreferences.current = { ...written, ...adopted };
  });
  // Pruning runs only when this window's workspace list changes, so adopting
  // another window's ids never prunes one this window hasn't loaded yet.
  const prunedWorkspaces = React.useRef<typeof workspaces | null>(null);
  React.useEffect(() => {
    if (!workspaceRegistryReady) return;
    const own: Partial<SidebarPreferences> = {
      chatSort,
      projectSort,
      projectOrder,
      expandedWorkspaceIds: [...expandedWorkspaceIds],
      machineFilter,
      projectGrouping,
    };
    const written = writtenPreferences.current;
    const patch = Object.fromEntries(
      Object.entries(own).filter(
        ([field, value]) =>
          JSON.stringify(value) !== JSON.stringify(written[field as keyof SidebarPreferences]),
      ),
    ) as Partial<SidebarPreferences>;
    writtenPreferences.current = own;
    if (Object.keys(patch).length === 0 && prunedWorkspaces.current === workspaces) return;
    prunedWorkspaces.current = workspaces;
    writeSidebarPreferences(
      patch,
      workspaces.map((workspace) => workspace.id),
    );
  }, [
    chatSort,
    expandedWorkspaceIds,
    machineFilter,
    projectGrouping,
    projectOrder,
    projectSort,
    workspaceRegistryReady,
    workspaces,
  ]);

  const openInboxEntry = React.useCallback(
    (entry: InboxEntry | undefined) => {
      if (!entry) return;
      if (entry.source.kind === "remote") void openRemoteChat(entry.source.chat);
      else if (entry.source.kind === "bot") void navigate(botChatPath(entry.source.bot.id));
      else if (entry.source.kind === "remoteBot") openHostBot(entry.hostId, entry.source.botId);
      else void openChat(entry.source.chat);
    },
    [navigate, openChat, openRemoteChat, openHostBot],
  );

  // In the Inbox, ⌘1–9 and previous/next follow its visible rows, remote ones
  // and held Bots included, in the order that numbers their hints.
  // The last order that listed the open chat: previous/next step from its old
  // place after Mark done or Snooze takes it out of the list.
  const activeInboxOrderRef = React.useRef<{ key: string; keys: readonly string[] } | null>(null);
  React.useEffect(() => {
    if (!inboxActive) return;
    if (activeInboxKey && inboxShortcutKeys.includes(activeInboxKey)) {
      activeInboxOrderRef.current = { key: activeInboxKey, keys: inboxShortcutKeys };
    }
    const remembered = activeInboxOrderRef.current;
    const lastOrder = remembered && remembered.key === activeInboxKey ? remembered.keys : undefined;
    const resolve = resolveInboxEntry(inboxEntriesByKey, inboxUnlisted);
    const { jump, previous, next } = inboxShortcutTargets(
      inboxShortcutKeys,
      resolve,
      activeInboxKey,
      lastOrder,
    );
    const unregister = jump.flatMap((entry, index) =>
      entry
        ? [registerCommand(`chat.jump.${index + 1}` as CommandId, () => openInboxEntry(entry))]
        : [],
    );
    if (previous) unregister.push(registerCommand("chat.previous", () => openInboxEntry(previous)));
    if (next) unregister.push(registerCommand("chat.next", () => openInboxEntry(next)));
    return () => unregister.forEach((dispose) => dispose());
  }, [
    activeInboxKey,
    inboxActive,
    inboxEntriesByKey,
    inboxShortcutKeys,
    inboxUnlisted,
    openInboxEntry,
    registerCommand,
  ]);

  React.useEffect(() => {
    if (inboxActive) return;
    const unregister = shortcutAssignments.map(({ chat, number }) =>
      registerCommand(`chat.jump.${number}` as CommandId, () => {
        void openChat(chat);
      }),
    );
    if (chatNavigationTargets.previous) {
      unregister.push(
        registerCommand("chat.previous", () => {
          void openChat(chatNavigationTargets.previous);
        }),
      );
    }
    if (chatNavigationTargets.next) {
      unregister.push(
        registerCommand("chat.next", () => {
          void openChat(chatNavigationTargets.next);
        }),
      );
    }
    return () => unregister.forEach((dispose) => dispose());
  }, [chatNavigationTargets, inboxActive, openChat, registerCommand, shortcutAssignments]);

  // Move to a workspace and open its latest chat, or an unsaved draft if empty.
  const enterWorkspace = React.useCallback(
    async (id: string, allowDirtyDiscard = false) => {
      const blocked = environmentWorkBlockedReason(
        {
          gitBusy: environmentGuards.gitOperationBusy,
          saving: environmentGuards.editorState.saving,
          dirty: environmentGuards.editorState.dirty && !allowDirtyDiscard,
        },
        "switching workspaces",
      );
      if (blocked) {
        toast.info(blocked);
        return false;
      }
      if (environmentGuards.agentBusy) environmentGuards.cancelAgent?.();
      const list = await chatsApi.list(id);
      if (list.length === 0 && appendReconciliationRequired) {
        toast.error("Reload Aiden before creating a chat in this workspace.");
        return false;
      }
      const target = list[0] ?? createChatDraft(id).chat;
      const previousWorkspaceId = activeId;
      select(id);
      try {
        await navigate({ to: "/chat/$chatId", params: { chatId: target.id } });
      } catch (error) {
        if (!list.length) discardChatDraft(target.id);
        if (previousWorkspaceId) select(previousWorkspaceId);
        throw error;
      }
      return true;
    },
    [
      activeId,
      appendReconciliationRequired,
      environmentGuards.agentBusy,
      environmentGuards.cancelAgent,
      environmentGuards.editorState.dirty,
      environmentGuards.editorState.saving,
      environmentGuards.gitOperationBusy,
      navigate,
      qc,
      select,
    ],
  );

  const openFolderWorkspace = React.useCallback(async () => {
    if (workspaceSwitchBlocked || appendReconciliationRequired) return;
    const ws = await workspacesApi.createFromFolder();
    if (!ws) return;
    await qc.invalidateQueries({ queryKey: queryKeys.workspaces });
    await enterWorkspace(ws.id);
  }, [appendReconciliationRequired, enterWorkspace, qc, workspaceSwitchBlocked]);

  const newEmptyWorkspace = React.useCallback(async () => {
    if (workspaceSwitchBlocked || appendReconciliationRequired) return;
    const ws = await workspacesApi.create({ permission: "ask" });
    await qc.invalidateQueries({ queryKey: queryKeys.workspaces });
    await enterWorkspace(ws.id);
  }, [appendReconciliationRequired, enterWorkspace, qc, workspaceSwitchBlocked]);

  const renameWithApple = async (chat: ChatMeta) => {
    if (renamingWithAppleId) return;
    if (!appleRenameReady) {
      toast.info(appleRenameDetail);
      return;
    }
    setRenamingWithAppleId(chat.id);
    try {
      const result = await chatsApi.renameWithFoundationModels(chat.id);
      if (result.changed) toast.success(`Renamed to “${result.title}”.`);
      else toast.info(`“${result.title}” already fits this chat.`);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Apple couldn't rename that chat.");
      await qc.invalidateQueries({
        queryKey: queryKeys.foundationModelsConnection,
      });
    } finally {
      setRenamingWithAppleId(null);
    }
  };

  // ⌘K → Delete chat… asks about the open chat, through the same confirmation.
  const activeListedChat = (chats.data ?? []).find((chat) => chat.id === activeChatId);
  useCommandHandler(
    "chat.delete",
    () => {
      if (!activeListedChat) return;
      modalsRef.current?.openDelete(activeListedChat, null);
    },
    activeListedChat !== undefined && renamingWithAppleId !== activeListedChat.id,
  );

  const workspaceHiddenWithoutRemainingChats = React.useCallback(
    (workspaceId: string, excludingChatIds: ReadonlySet<string>): boolean => {
      const ws = workspaces.find((entry) => entry.id === workspaceId);
      if (ws !== undefined && !isNoWorkspace(ws)) return false;
      return !(chats.data ?? []).some(
        (other) =>
          !excludingChatIds.has(other.id) &&
          persistedChatWorkspaceId(other.workspaceId) === workspaceId,
      );
    },
    [chats.data, workspaces],
  );

  const openBulkDelete = () => {
    const listed = new Map((chats.data ?? []).map((chat) => [chat.id, chat] as const));
    // A chat Apple is renaming can't be deleted yet, as with a single Delete.
    const targets = rowSelection.ids.flatMap((id) =>
      id === renamingWithAppleId ? [] : (listed.get(id) ?? []),
    );
    if (targets.length > 0) modalsRef.current?.openBulkDelete(targets);
  };

  // Warm the transcript before the click lands so opening a chat does not blank
  // the pane on `chat.isLoading`. Cached entries resolve without a second read.
  const prefetchChat = React.useCallback(
    (id: string) => {
      void qc.prefetchQuery({
        queryKey: queryKeys.chat(id),
        queryFn: () => chatsApi.get(id),
      });
    },
    [qc],
  );

  const newAgentInWorkspace = React.useCallback(
    async (workspaceId: string) => {
      if (appendReconciliationRequired || settingsBlockedReason) {
        if (settingsBlockedReason) toast.info(settingsBlockedReason);
        return;
      }
      setExpandedWorkspaceIds((current) => new Set(current).add(workspaceId));
      try {
        await newChat.openNewChatIn(workspaceId);
      } catch (error) {
        toast.error(error instanceof Error ? error.message : "Aiden could not create a chat.");
      }
    },
    [appendReconciliationRequired, newChat, settingsBlockedReason],
  );

  const newAgent = React.useCallback(async () => {
    if (!activeId) return;
    await newAgentInWorkspace(activeId);
  }, [activeId, newAgentInWorkspace]);

  const toggleWorkspace = React.useCallback((workspaceId: string) => {
    setExpandedWorkspaceIds((current) => {
      const next = new Set(current);
      if (next.has(workspaceId)) next.delete(workspaceId);
      else next.add(workspaceId);
      return next;
    });
  }, []);

  const toggleRemoteProject = React.useCallback((key: string) => {
    setExpandedRemoteKeys((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  const changeProjectSort = React.useCallback(
    (sort: SidebarProjectSort) => {
      if (sort === "manual" && projectSort !== "manual") {
        // Start manual order from the list on screen so choosing Manual never reshuffles it.
        const displayed = organized.projectOrder;
        setProjectOrder((stored) => mergeProjectOrder(displayed, stored));
      }
      setProjectSort(sort);
    },
    [organized.projectOrder, projectSort],
  );

  const commitProjectOrder = React.useCallback((arranged: string[]) => {
    setProjectOrder((stored) => mergeProjectOrder(arranged, stored));
  }, []);

  const endProjectDrag = React.useCallback(() => {
    setDraggedProjectKey(null);
    setProjectDropTarget(null);
  }, []);

  const revealWorkspace = React.useCallback(async (workspace: Workspace) => {
    try {
      await workspacesApi.openFolder(workspace.id);
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : `Aiden could not reveal “${workspace.name}”.`,
      );
    }
  }, []);

  // The open draft and any unsent draft with text, newest first, under their
  // workspaces. Hidden while searching, and once the first send lists the chat.
  const draftsByWorkspace = React.useMemo(() => {
    const grouped = new Map<string, ChatMeta[]>();
    if (searching || chatDrafts.length === 0) return grouped;
    const listed = new Set((chats.data ?? []).map((chat) => chat.id));
    let resolveGroupId: ((workspaceId: string) => string) | undefined;
    for (let index = chatDrafts.length - 1; index >= 0; index -= 1) {
      const { chat } = chatDrafts[index]!;
      if (!chat.workspaceId || listed.has(chat.id)) continue;
      // Drafts in any hidden No workspace folder show under the one Chats group.
      resolveGroupId ??= resolveSidebarGroupWorkspaceId(workspaces, workspacesById);
      const groupId = resolveGroupId(chat.workspaceId);
      const drafts = grouped.get(groupId);
      if (drafts) drafts.push(chat);
      else grouped.set(groupId, [chat]);
    }
    return grouped;
  }, [chatDrafts, chats.data, searching, workspaces, workspacesById]);
  const renderDraftRow = (draft: ChatMeta, indented = true) => (
    <SidebarListItem
      key={`draft:${draft.id}`}
      data-roving-item
      className={indented ? "pl-8" : undefined}
      data-draft-chat={draft.id}
      aria-description="Unsent draft"
      title={<span className="italic">New chat</span>}
      selected={draft.id === activeChatId}
      onClick={() => {
        if (draft.id === activeChatId) requestChatDraftComposerFocus(draft.id);
        else void openChat(draft).then(() => requestChatDraftComposerFocus(draft.id));
      }}
    />
  );

  // Local Mark read covers only the output the row rendered, so a reply that
  // lands mid-click stays unread.
  // False when the chat holds no message the row's output names, or the host
  // wrote no marker.
  const sendLocalChatRead = async (chat: ChatMeta): Promise<boolean> => {
    if (chat.lastAssistantMessageId) return chatsApi.markRead(chat.id, chat.lastAssistantMessageId);
    // Rows saved by an older build carry only the reply timestamp and sequence.
    const session = await qc.fetchQuery({
      queryKey: queryKeys.chat(chat.id),
      queryFn: () => chatsApi.get(chat.id),
      staleTime: 0,
    });
    const through = session
      ? markReadThroughMessageId(session.messages, chat.lastAssistantAt, chat.lastAssistantSequence)
      : null;
    if (!through) return false;
    // The host writes no marker when the chat or that message is gone by now.
    return await chatsApi.markRead(chat.id, through);
  };
  const markLocalChatRead = async (chat: ChatMeta) => {
    try {
      await sendLocalChatRead(chat);
    } catch (error) {
      toast.error(userFacingErrorMessage(error, MARK_READ_FAILED));
    }
  };
  // With Mark done or Snooze the row already reads as read, so a read that
  // can't be sent says so (and the row reads unread again).
  const markLocalChatReadForTriage = async (chat: ChatMeta) => {
    if (!(await sendLocalChatRead(chat))) throw new Error(MARK_READ_FAILED);
  };

  const rowDispatchRef = React.useRef<SidebarRowDispatch>(null!);
  rowDispatchRef.current = {
    openChat: (chat) => void openChat(chat),
    prefetchChat,
    openRemoteChat: (chat) => void openRemoteChat(chat),
    openBotChat: (botId) => void navigate(botChatPath(botId)),
    openHostBot: (hostId, botId) => openHostBot(hostId, botId),
    renameWithApple: (chat) => void renameWithApple(chat),
    markLocalChatRead: (chat) => void markLocalChatRead(chat),
    markLocalChatReadForTriage,
    markRemoteChatRead: (chat) => void markRemoteChatRead(chat),
    sendRemoteChatRead,
    markBotReplySeen: (botId, lastReplyAt) =>
      botSidebarPreferenceActions.markReplySeen(botId, lastReplyAt),
    triageAct: triage.act,
    openRename: (chat) => modalsRef.current?.openRename(chat),
    openRemoteRename: (target, initialTitle) =>
      modalsRef.current?.openRemoteRename(target, initialTitle),
    openDelete: (chat) => {
      const returnTo =
        rovingRef.current?.querySelector<HTMLElement>(
          `[data-select-id="${CSS.escape(chat.id)}"]`,
        ) ?? null;
      modalsRef.current?.openDelete(chat, returnTo);
    },
  };

  const modalsContextRef = React.useRef<SidebarModalsContext>(null!);
  modalsContextRef.current = {
    activeId,
    activeChatId,
    agentBusy: environmentGuards.agentBusy,
    cancelAgent: environmentGuards.cancelAgent,
    gitOperationBusy: environmentGuards.gitOperationBusy,
    setGitOperationBusy: environmentActions.setGitOperationBusy,
    editorState: environmentGuards.editorState,
    workspaces,
    clearRowSelection: rowSelection.clear,
    rovingRef,
    enterWorkspace,
    workspaceHiddenWithoutRemainingChats,
    peerHostViews: peerHosts.views,
    remoteRowsRef,
    platform: capabilities.platform,
    renamingWithAppleId,
    navigate,
  };

  const renderChatRow = (
    chat: ChatMeta,
    indented = false,
    liveContext = false,
    inbox?: { entry: InboxEntry; context: InboxRowContext },
  ) => {
    const shortcutNumber = inbox
      ? inboxShortcutNumbers.get(inbox.entry.key)
      : shortcutNumberByChatId.get(chat.id);
    const shortcutBinding = shortcutNumber
      ? commandBinding(`chat.jump.${shortcutNumber}` as CommandId)
      : null;
    const rowState = chatRowStateFor(
      chatActivity,
      chat.id,
      chat.id === activeChatId && environmentGuards.agentBusy,
    );
    // The open chat is being viewed, so its own output never reads as unread.
    const unread =
      chat.id !== activeChatId &&
      isChatUnread(chat.lastAssistantAt, readMarkers, chat.id, chat.lastAssistantSequence);
    const forkedFrom = chat.forkedFrom
      ? forkedFromLabel(chatTitlesById.get(chat.forkedFrom.chatId))
      : undefined;
    const startedByChat = chat.startedBy ? startedByLabel(chat.startedBy, leadNames) : undefined;
    const isRevealing = titleReveal?.chatId === chat.id;
    return (
      <LocalSidebarChatRow
        key={chat.id}
        chat={chat}
        selected={chat.id === activeChatId}
        rowState={rowState}
        unread={unread}
        indented={indented}
        liveContext={liveContext}
        workspace={chat.workspaceId ? workspacesById.get(chat.workspaceId) : undefined}
        pullRequests={sidebarPullRequests[chat.id]}
        pullRequestsKnown={sidebarPullRequestsKnown.has(chat.id)}
        forkedFrom={forkedFrom}
        startedByChat={startedByChat}
        shortcutHint={shortcutBinding ? prettyAccelerator(shortcutBinding) : undefined}
        shortcutsRevealed={chatShortcutsVisible}
        ariaKeyShortcuts={ariaKeyShortcut(shortcutBinding)}
        renamingWithApple={renamingWithAppleId === chat.id}
        anyRenamingWithApple={renamingWithAppleId !== null}
        showAppleRename={capabilities.appleFoundationModels && foundationModels.data !== null}
        appleRenameReady={appleRenameReady}
        foundationModelsLoading={foundationModels.isLoading}
        appleRenameDetail={appleRenameDetail}
        titleRevealVersion={isRevealing ? titleReveal.version : undefined}
        titleRevealPreviousTitle={isRevealing ? titleReveal.previousTitle : undefined}
        selectId={inbox ? undefined : chat.id}
        inSelection={inbox ? false : rowSelection.has(chat.id)}
        inboxEntry={inbox?.entry}
        inboxContext={inbox?.context}
        hasHosts={hasHosts}
        dispatchRef={rowDispatchRef}
        onMenuOpen={handleChatMenuOpen}
      />
    );
  };

  // A Bot's Inbox row: its avatar and "Bot" in place of a project. Opening it
  // opens the Bot's chat; Mark read records its newest reply as seen.
  const renderBotInboxRow = (
    entry: InboxEntry,
    source: Extract<InboxEntry["source"], { kind: "bot" }>,
    context: InboxRowContext,
  ) => {
    const shortcutNumber = inboxShortcutNumbers.get(entry.key);
    const shortcutBinding = shortcutNumber
      ? commandBinding(`chat.jump.${shortcutNumber}` as CommandId)
      : null;
    return (
      <BotInboxSidebarRow
        key={entry.key}
        entry={entry}
        bot={source.bot}
        working={source.working}
        lastReplyAt={source.lastReplyAt}
        hasHosts={hasHosts}
        shortcutHint={shortcutBinding ? prettyAccelerator(shortcutBinding) : undefined}
        shortcutsRevealed={chatShortcutsVisible}
        ariaKeyShortcuts={ariaKeyShortcut(shortcutBinding)}
        inboxContext={context}
        dispatchRef={rowDispatchRef}
      />
    );
  };

  // A paired host's Bot: opening it opens its chat on that host. It has no read
  // state there, so it offers no Mark read; its next run clears a failure.
  const renderRemoteBotInboxRow = (
    entry: InboxEntry,
    source: Extract<InboxEntry["source"], { kind: "remoteBot" }>,
    context: InboxRowContext,
  ) => {
    const shortcutNumber = inboxShortcutNumbers.get(entry.key);
    const shortcutBinding = shortcutNumber
      ? commandBinding(`chat.jump.${shortcutNumber}` as CommandId)
      : null;
    return (
      <RemoteBotInboxSidebarRow
        key={entry.key}
        entry={entry}
        botId={source.botId}
        name={source.name}
        avatar={source.avatar}
        working={source.working}
        hasHosts={hasHosts}
        busy={openingHostBot === `${entry.hostId}/${source.botId}`}
        shortcutHint={shortcutBinding ? prettyAccelerator(shortcutBinding) : undefined}
        shortcutsRevealed={chatShortcutsVisible}
        ariaKeyShortcuts={ariaKeyShortcut(shortcutBinding)}
        inboxContext={context}
        dispatchRef={rowDispatchRef}
      />
    );
  };

  // Remote rows offer only what this Mac's client for that host supports; stale rows look muted.
  const renderRemoteChatRow = (
    chat: RemoteSidebarChat,
    indented = false,
    inbox?: { entry: InboxEntry; context: InboxRowContext },
  ) => {
    const shortcutNumber = inbox ? inboxShortcutNumbers.get(inbox.entry.key) : undefined;
    const shortcutBinding = shortcutNumber
      ? commandBinding(`chat.jump.${shortcutNumber}` as CommandId)
      : null;
    return (
      <RemoteSidebarChatRow
        key={chat.key}
        chat={chat}
        selected={
          activeRemoteChat?.hostId === chat.hostId && activeRemoteChat.chatId === chat.chatId
        }
        indented={indented}
        capabilitiesForHost={remoteCapabilities.get(chat.hostId)}
        shortcutHint={shortcutBinding ? prettyAccelerator(shortcutBinding) : undefined}
        shortcutsRevealed={chatShortcutsVisible}
        ariaKeyShortcuts={ariaKeyShortcut(shortcutBinding)}
        hasHosts={hasHosts}
        inboxEntry={inbox?.entry}
        inboxContext={inbox?.context}
        dispatchRef={rowDispatchRef}
      />
    );
  };

  const renderSidebarChat = (summary: SidebarRow, indented = false, liveContext = false) =>
    isRemoteSidebarChat(summary)
      ? renderRemoteChatRow(summary, indented)
      : renderChatRow(summary.chat, indented, liveContext);

  // A workspace that lives only on a paired host. Its rows are last-known while the
  // host is unreachable, and nothing here changes the host's data.
  const renderRemoteProjectGroup = ({
    group,
    primary,
    visibleChats,
    remainingChatCount,
    dropProps,
    dragProps,
    dropIndicator,
    moveItems,
  }: {
    group: SidebarProjectGroup<SidebarEntry, SidebarRow>;
    primary: RemoteSidebarProject;
    visibleChats: SidebarRow[];
    remainingChatCount: number;
    dropProps: React.HTMLAttributes<HTMLDivElement>;
    dragProps: React.HTMLAttributes<HTMLDivElement>;
    dropIndicator: React.ReactNode;
    moveItems: React.ReactNode;
  }) => {
    const projectKey = group.project.key;
    const expanded = searching || expandedRemoteKeys.has(projectKey);
    const name = group.project.name;
    const accessibleName = `${name}, on ${primary.hostLabel}${primary.stale ? ", offline" : ""}`;
    return (
      <RowGroup
        key={projectKey}
        data-remote-project={primary.stale ? "stale" : "live"}
        {...dropProps}
        dropIndicator={dropIndicator}
        dragProps={dragProps}
        expanded={expanded}
        icon={<Folder />}
        accessibleName={accessibleName}
        onToggle={() => toggleRemoteProject(projectKey)}
        title={
          <span className="flex min-w-0 flex-col">
            <span className={primary.stale ? "truncate text-secondary" : "truncate"}>{name}</span>
            <span className="flex min-w-0 items-center gap-1 text-small text-tertiary">
              {primary.branchName ? (
                <span className="max-w-[45%] truncate">{primary.branchName} ·</span>
              ) : null}
              <span className="truncate">{primary.hostLabel}</span>
            </span>
            <MachineBadges
              labels={projectEntryMachineLabels(group.project, capabilities.platform)}
            />
          </span>
        }
        actions={
          <div className="group/workspace-actions relative size-7 shrink-0">
            <SidebarOverflowMenu
              ariaLabel={`Actions for ${accessibleName}`}
              triggerClassName="workspace-overflow-trigger pointer-events-none absolute inset-0 size-7 text-tertiary opacity-0 group-hover/workspace:pointer-events-auto group-hover/workspace:opacity-100 focus-visible:pointer-events-auto focus-visible:opacity-100 data-[state=open]:pointer-events-auto data-[state=open]:opacity-100"
              contentClassName="w-64"
            >
              {() => (
                <>
                  <DropdownMenuItem
                    disabled={group.chats.length === 0}
                    onSelect={() => openSidebarChat(latestProjectChat(group))}
                  >
                    Open latest chat
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    disabled={primary.stale}
                    onSelect={() =>
                      void navigate({
                        to: "/host/$hostId/new",
                        params: { hostId: primary.hostId },
                        search: { workspaceId: primary.workspaceId },
                      })
                    }
                  >
                    {`New chat on ${primary.hostLabel}`}
                  </DropdownMenuItem>
                  {moveItems}
                </>
              )}
            </SidebarOverflowMenu>
          </div>
        }
      >
        {visibleChats.map((summary) => renderSidebarChat(summary, true))}
        {group.chats.length === 0 ? (
          <SidebarListItem
            data-roving-item
            className="pl-9 text-secondary"
            title="No chats yet"
            disabled
          />
        ) : null}
        {remainingChatCount > 0 ? (
          <SidebarListItem
            data-roving-item
            className="pl-9 text-secondary"
            title={`Show ${remainingChatCount} more`}
            onClick={() => setRevealedRemoteKeys((current) => new Set(current).add(projectKey))}
          />
        ) : null}
      </RowGroup>
    );
  };

  const machineFilterChip =
    hasHosts && shownMachines !== "all" ? (
      <MachineFilterChip
        label={machineFilterLabel(shownMachines, peerHosts.hosts, capabilities.platform)}
        onClear={() => setMachineFilter("all")}
      />
    ) : null;
  // Design mode's sidebar: ‹ All workspaces, then the one workspace's heading,
  // drawn like its row in the full list, and every chat in it.
  const renderScopedProject = (workspace: Workspace) => {
    const chatsGroup = isNoWorkspace(workspace);
    const name = chatsGroup
      ? NO_WORKSPACE_GROUP_LABEL
      : workspaceDisplayName(workspace, workspaces);
    const group = organized.projectGroups[0];
    const drafts = draftsByWorkspace.get(workspace.id) ?? [];
    return (
      <div data-sidebar-scope-list className="flex flex-col gap-3">
        <SidebarListItem
          data-roving-item
          className="text-secondary"
          icon={<ChevronLeft />}
          title="All workspaces"
          onClick={() => onClearScope?.()}
        />
        <div data-sidebar-scope className="flex flex-col gap-0.5">
          <div
            data-sidebar-scope-heading
            className="flex min-h-9 min-w-0 items-center gap-2.5 px-2.5 py-1.5 text-regular text-primary"
          >
            <span aria-hidden="true" className="flex shrink-0 text-secondary [&_svg]:size-4.5">
              {chatsGroup ? <MessageCircle /> : <Folder />}
            </span>
            <span className="flex min-w-0 flex-1 flex-col">
              <h2 className="truncate text-regular font-normal">{name}</h2>
              {!chatsGroup && workspace.folderPath ? (
                <span className="flex min-w-0 items-center gap-1 text-small text-tertiary">
                  {workspace.managedWorktree?.branch ? (
                    <span className="max-w-[45%] truncate">
                      {workspace.managedWorktree.branch} ·
                    </span>
                  ) : null}
                  <WorkspacePathLabel
                    path={workspace.folderPath}
                    format={pathPreferences.workspacePathFormat}
                  />
                </span>
              ) : null}
            </span>
          </div>
          {drafts.map((draft) => renderDraftRow(draft, false))}
          {group ? (
            group.chats.map((summary) => renderSidebarChat(summary))
          ) : drafts.length === 0 ? (
            <EmptyState
              placement="inline"
              title="No matches"
              description="Try a different search."
            />
          ) : null}
        </div>
      </div>
    );
  };
  // After ‹ All workspaces, one row offers the design chat's workspace back,
  // while that workspace has chats to show.
  const restorableScopeWorkspace =
    !scope &&
    scopedLocalSidebar(restorableScopeWorkspaceId, workspaces, sidebarProjects, sidebarChats)
      ? workspaces.find((workspace) => workspace.id === restorableScopeWorkspaceId)
      : undefined;
  const restoreScopeRow = restorableScopeWorkspace ? (
    <SidebarListItem
      data-roving-item
      data-sidebar-restore-scope
      className="mb-3 text-secondary"
      icon={<Folder />}
      title={`Show only ${
        isNoWorkspace(restorableScopeWorkspace)
          ? NO_WORKSPACE_GROUP_LABEL
          : (workspaceNameMap.get(restorableScopeWorkspace.id) ??
            workspaceDisplayName(restorableScopeWorkspace, workspaces))
      }`}
      onClick={() => onRestoreScope?.()}
    />
  ) : null;

  const sidebarOrganizationMenu = (
    <SidebarOverflowMenu
      ariaLabel="Organize sidebar"
      triggerClassName="size-7 text-tertiary"
      contentClassName="w-56"
    >
      {() => (
        <SidebarOrganizeMenuItems
          view={view}
          chatSort={chatSort}
          projectSort={projectSort}
          onViewChange={setView}
          onChatSortChange={setChatSort}
          onProjectSortChange={changeProjectSort}
          machines={
            hasHosts
              ? {
                  hosts: peerHosts.hosts,
                  filter: shownMachines,
                  grouping: projectGrouping,
                  onFilterChange: setMachineFilter,
                  onGroupingChange: setProjectGrouping,
                }
              : undefined
          }
        />
      )}
    </SidebarOverflowMenu>
  );

  const workspaceCreationMenu = (
    <SidebarOverflowMenu
      ariaLabel="Add workspace"
      triggerClassName="size-7 text-tertiary"
      contentClassName="w-64"
      triggerIcon={<FolderPlus />}
    >
      {() => (
        <>
          <DropdownMenuItem
            disabled={workspaceSwitchBlocked || appendReconciliationRequired}
            onSelect={openFolderWorkspace}
          >
            Open folder as workspace…
          </DropdownMenuItem>
          <DropdownMenuItem
            disabled={workspaceSwitchBlocked || appendReconciliationRequired}
            onSelect={newEmptyWorkspace}
          >
            New empty workspace
          </DropdownMenuItem>
        </>
      )}
    </SidebarOverflowMenu>
  );

  const chatListHeader = (
    <SectionHeader
      label={chatViewTitle}
      accessory={machineFilterChip}
      actions={sidebarOrganizationMenu}
    />
  );

  return (
    <>
      <Sidebar
        listRegionRef={rovingRef}
        belowList={
          inboxActive ? (
            <div
              ref={setInboxShelfHost}
              data-inbox-shelf-host=""
              className="dimmable relative z-1 flex min-h-0 shrink-0 flex-col empty:hidden"
            />
          ) : rowSelection.ids.length >= 2 ? (
            <SelectionBar
              count={rowSelection.ids.length}
              onDelete={openBulkDelete}
              onClear={rowSelection.clear}
            />
          ) : undefined
        }
        searchable
        searchPlaceholder="Search chats…"
        searchValue={search}
        onSearchChange={setSearch}
        actions={
          <SplitView.SidebarToggle>
            <HistoryNavButtons />
          </SplitView.SidebarToggle>
        }
        footer={
          <SidebarFooter>
            <UpdateReadyBanner blockedReason={updateRestartBlockedReason} />
            <div className="flex flex-col gap-0.5" title={settingsBlockedReason}>
              <SidebarListItem
                icon={<UserRound />}
                title="Profile"
                selected={pathname === "/profile"}
                disabled={Boolean(settingsBlockedReason)}
                onClick={() => navigate({ to: "/profile" })}
              />
              <div className="flex min-w-0 items-center gap-0.5">
                <SidebarListItem
                  icon={<Settings />}
                  title="Settings"
                  selected={pathname === "/settings"}
                  disabled={Boolean(settingsBlockedReason)}
                  className="min-w-0 flex-1"
                  onClick={() => navigate({ to: "/settings" })}
                />
                <RemoteConnectionPopover
                  settingsBlockedReason={settingsBlockedReason}
                  onManage={openRemoteSettings}
                />
              </div>
            </div>
          </SidebarFooter>
        }
      >
        <SidebarPrimaryNav
          pathname={pathname}
          capabilities={capabilities}
          newAgentDisabled={!activeId || appendReconciliationRequired}
          onNewAgent={() => void newAgent()}
          onNewChatIn={() => execute("chat.newIn")}
          newChatInKeyShortcut={ariaKeyShortcut(commandBinding("chat.newIn"))}
          onNavigate={(to) => void navigate(to === "/bots" ? botListLocation() : { to })}
          openBotShownBelow={botInbox.listed.some(
            (entry) => entry.signals.isOpen && inboxEntriesByKey.has(entry.key),
          )}
        />

        {hasHosts ? (
          <RemoteHostStatusList
            hosts={peerHosts.hosts}
            filter={shownMachines}
            onReconnect={reconnectHost}
            onManage={openPeerHostSettings}
          />
        ) : null}

        <SidebarList>
          {restoreScopeRow}
          {scope ? (
            renderScopedProject(scope.project.workspace)
          ) : view === "projects" ? (
            <SidebarListGroup
              title={
                <SectionHeader
                  label="Workspaces"
                  accessory={machineFilterChip}
                  actions={
                    <span className="flex items-center gap-0.5">
                      {sidebarOrganizationMenu}
                      {workspaceCreationMenu}
                    </span>
                  }
                />
              }
            >
              {chats.isLoading ? (
                <EmptyState
                  placement="inline"
                  title="Loading chats…"
                  description="Reading workspace history."
                />
              ) : chats.isError ? (
                <div role="alert" className="flex flex-col gap-1">
                  <EmptyState
                    placement="inline"
                    title="Chats couldn’t load"
                    description="Retry before starting a chat from an empty workspace."
                  />
                  <SidebarListItem title="Retry" onClick={() => void chats.refetch()} />
                </div>
              ) : organized.projectGroups.length === 0 ? (
                <EmptyState
                  placement="inline"
                  title={
                    search.trim()
                      ? "No matches"
                      : shownMachines !== "all"
                        ? `No workspaces on ${machineFilterLabel(shownMachines, peerHosts.hosts, capabilities.platform)}`
                        : "No workspaces yet"
                  }
                  description={
                    search.trim()
                      ? "Try a different search."
                      : shownMachines !== "all"
                        ? "Choose All computers in Organize to see every workspace."
                        : "Add a folder or create an empty workspace to begin."
                  }
                />
              ) : (
                organized.projectGroups.map((group) => {
                  const projectKey = group.project.key;
                  const primary = group.project.primary;
                  const visibleChats = visibleProjectChats(group, displayOptions);
                  const remainingChatCount = group.chats.length - visibleChats.length;
                  const dropPlacement =
                    projectDropTarget?.key === projectKey ? projectDropTarget.placement : null;
                  const dropProps = {
                    "data-project-drop": dropPlacement ?? undefined,
                    onDragOver:
                      manualReorderEnabled && draggedProjectKey && draggedProjectKey !== projectKey
                        ? (event: React.DragEvent<HTMLDivElement>) => {
                            event.preventDefault();
                            event.dataTransfer.dropEffect = "move";
                            const bounds = event.currentTarget.getBoundingClientRect();
                            const placement =
                              event.clientY < bounds.top + bounds.height / 2 ? "before" : "after";
                            if (dropPlacement !== placement) {
                              setProjectDropTarget({ key: projectKey, placement });
                            }
                          }
                        : undefined,
                    onDrop:
                      manualReorderEnabled && draggedProjectKey
                        ? (event: React.DragEvent<HTMLDivElement>) => {
                            event.preventDefault();
                            if (dropPlacement && draggedProjectKey !== projectKey) {
                              commitProjectOrder(
                                moveProjectKeyTo(
                                  organized.projectOrder,
                                  draggedProjectKey,
                                  projectKey,
                                  dropPlacement,
                                ),
                              );
                            }
                            endProjectDrag();
                          }
                        : undefined,
                  };
                  const dragProps = {
                    draggable: manualReorderEnabled || undefined,
                    onDragStart: manualReorderEnabled
                      ? (event: React.DragEvent<HTMLDivElement>) => {
                          event.dataTransfer.effectAllowed = "move";
                          event.dataTransfer.setData("text/plain", group.project.name);
                          setDraggedProjectKey(projectKey);
                        }
                      : undefined,
                    onDragEnd: manualReorderEnabled ? endProjectDrag : undefined,
                  };
                  const dropIndicator = dropPlacement ? (
                    <div
                      aria-hidden="true"
                      className={`pointer-events-none absolute inset-x-2 z-10 h-0.5 rounded-pill bg-accent ${
                        dropPlacement === "before" ? "-top-px" : "-bottom-px"
                      }`}
                    />
                  ) : null;
                  const moveItems =
                    projectSort === "manual" ? (
                      <>
                        <DropdownMenuSeparator />
                        <DropdownMenuItem
                          disabled={
                            searching || !canMoveProjectKey(organized.projectOrder, projectKey, -1)
                          }
                          onSelect={() =>
                            commitProjectOrder(
                              moveProjectKey(organized.projectOrder, projectKey, -1),
                            )
                          }
                        >
                          Move up
                        </DropdownMenuItem>
                        <DropdownMenuItem
                          disabled={
                            searching || !canMoveProjectKey(organized.projectOrder, projectKey, 1)
                          }
                          onSelect={() =>
                            commitProjectOrder(
                              moveProjectKey(organized.projectOrder, projectKey, 1),
                            )
                          }
                        >
                          Move down
                        </DropdownMenuItem>
                      </>
                    ) : null;
                  if (isRemoteSidebarProject(primary)) {
                    return renderRemoteProjectGroup({
                      group,
                      primary,
                      visibleChats,
                      remainingChatCount,
                      dropProps,
                      dragProps,
                      dropIndicator,
                      moveItems,
                    });
                  }
                  const workspace = primary.workspace;
                  const chatsGroup = isNoWorkspace(workspace);
                  const groupName = chatsGroup
                    ? NO_WORKSPACE_GROUP_LABEL
                    : (workspaceNameMap.get(workspace.id) ??
                      workspaceDisplayName(workspace, workspaces));
                  const secondaryLabel = chatsGroup
                    ? undefined
                    : workspaceSecondaryLabel(workspace, pathPreferences);
                  const explicitlyExpanded = expandedWorkspaceIds.has(workspace.id);
                  const expanded = searching || explicitlyExpanded;
                  return (
                    <RowGroup
                      key={projectKey}
                      {...dropProps}
                      dropIndicator={dropIndicator}
                      dragProps={dragProps}
                      expanded={expanded}
                      icon={chatsGroup ? <MessageCircle /> : <Folder />}
                      accessibleName={workspaceAccessibleName(
                        workspace,
                        pathPreferences,
                        workspaces,
                      )}
                      onToggle={() => toggleWorkspace(workspace.id)}
                      title={
                        <span className="flex min-w-0 flex-col">
                          <span className="truncate">{groupName}</span>
                          {!chatsGroup &&
                          workspace.folderPath &&
                          pathPreferences.showWorkspacePaths ? (
                            <span className="flex min-w-0 items-center gap-1 text-small text-tertiary">
                              {workspace.managedWorktree?.branch ? (
                                <span className="max-w-[45%] truncate">
                                  {workspace.managedWorktree.branch} ·
                                </span>
                              ) : null}
                              <WorkspacePathLabel
                                path={workspace.folderPath}
                                format={pathPreferences.workspacePathFormat}
                              />
                            </span>
                          ) : secondaryLabel ? (
                            <span className="truncate text-small text-tertiary">
                              {secondaryLabel}
                            </span>
                          ) : null}
                          <MachineBadges
                            labels={projectEntryMachineLabels(group.project, capabilities.platform)}
                          />
                        </span>
                      }
                      actions={
                        <>
                          <Button
                            variant="transparent"
                            size="small"
                            iconOnly
                            aria-label={
                              chatsGroup
                                ? "New chat without a workspace"
                                : `New chat in ${groupName}`
                            }
                            disabled={
                              Boolean(settingsBlockedReason) || appendReconciliationRequired
                            }
                            className="size-7 shrink-0 text-tertiary opacity-0 group-hover/workspace:opacity-100 group-focus-within/workspace:opacity-100 focus-visible:opacity-100"
                            onClick={() => void newAgentInWorkspace(workspace.id)}
                          >
                            <Plus />
                          </Button>
                          <div className="group/workspace-actions relative size-7 shrink-0">
                            <SidebarOverflowMenu
                              ariaLabel={`Actions for ${workspaceAccessibleName(workspace, pathPreferences, workspaces)}`}
                              triggerClassName="workspace-overflow-trigger pointer-events-none absolute inset-0 size-7 text-tertiary opacity-0 group-hover/workspace:pointer-events-auto group-hover/workspace:opacity-100 focus-visible:pointer-events-auto focus-visible:opacity-100 data-[state=open]:pointer-events-auto data-[state=open]:opacity-100"
                              contentClassName="w-64"
                            >
                              {() => (
                                <>
                                  <DropdownMenuItem
                                    disabled={
                                      Boolean(settingsBlockedReason) || appendReconciliationRequired
                                    }
                                    onSelect={() => void newAgentInWorkspace(workspace.id)}
                                  >
                                    New chat
                                  </DropdownMenuItem>
                                  {workspaceHasOwnSettings(workspace) ? (
                                    <DropdownMenuItem
                                      onSelect={() => openWorkspaceSettings(workspace.id)}
                                    >
                                      Workspace settings…
                                    </DropdownMenuItem>
                                  ) : null}
                                  <DropdownMenuItem
                                    disabled={workspaceSwitchBlocked || group.chats.length === 0}
                                    title={
                                      group.chats.length === 0
                                        ? "Choose New chat to start this workspace."
                                        : undefined
                                    }
                                    onSelect={() => openSidebarChat(latestProjectChat(group))}
                                  >
                                    Open latest chat
                                  </DropdownMenuItem>
                                  {!chatsGroup && workspace.folderPath ? (
                                    <DropdownMenuItem
                                      onSelect={() => void revealWorkspace(workspace)}
                                    >
                                      Show in file manager
                                    </DropdownMenuItem>
                                  ) : null}
                                  {moveItems}
                                  {/* The Chats group is a view over hidden folders: nothing to remove. */}
                                  {!chatsGroup && workspaces.length > 1 ? (
                                    <DropdownMenuSeparator />
                                  ) : null}
                                  {workspaces.length > 1 && workspace.managedWorktree ? (
                                    <DropdownMenuItem
                                      disabled={workspaceActionBlocked}
                                      icon="trash"
                                      color="red"
                                      onSelect={() =>
                                        modalsRef.current?.openDeleteWorktree(workspace)
                                      }
                                    >
                                      Delete worktree…
                                    </DropdownMenuItem>
                                  ) : null}
                                  {!chatsGroup &&
                                  workspaces.length > 1 &&
                                  !workspace.managedWorktree ? (
                                    <DropdownMenuItem
                                      disabled={workspaceActionBlocked}
                                      icon="trash"
                                      color="red"
                                      onSelect={() =>
                                        modalsRef.current?.openRemoveWorkspace(workspace)
                                      }
                                    >
                                      Remove “{workspace.name}”
                                    </DropdownMenuItem>
                                  ) : null}
                                </>
                              )}
                            </SidebarOverflowMenu>
                          </div>
                        </>
                      }
                    >
                      {draftsByWorkspace.get(workspace.id)?.map((draft) => renderDraftRow(draft))}
                      {visibleChats.map((summary) =>
                        renderSidebarChat(summary, true, explicitlyExpanded),
                      )}
                      {group.chats.length === 0 && !draftsByWorkspace.has(workspace.id) ? (
                        <SidebarListItem
                          data-roving-item
                          className="pl-9 text-secondary"
                          icon={<SquarePen />}
                          title="New chat"
                          disabled={Boolean(settingsBlockedReason) || appendReconciliationRequired}
                          onClick={() => void newAgentInWorkspace(workspace.id)}
                        />
                      ) : null}
                      {remainingChatCount > 0 ? (
                        <SidebarListItem
                          data-roving-item
                          className="pl-9 text-secondary"
                          title={`Show ${remainingChatCount} more`}
                          onClick={() =>
                            setFullyRevealedWorkspaceIds((current) =>
                              new Set(current).add(workspace.id),
                            )
                          }
                        />
                      ) : null}
                    </RowGroup>
                  );
                })
              )}
            </SidebarListGroup>
          ) : chats.isLoading ? (
            <SidebarListGroup title={chatListHeader}>
              <EmptyState
                placement="inline"
                title="Loading chats…"
                description="Reading workspace history."
              />
            </SidebarListGroup>
          ) : chats.isError ? (
            <SidebarListGroup title={chatListHeader}>
              <div role="alert" className="flex flex-col gap-1">
                <EmptyState
                  placement="inline"
                  title="Chats couldn’t load"
                  description="Retry to restore workspace history."
                />
                <SidebarListItem title="Retry" onClick={() => void chats.refetch()} />
              </div>
            </SidebarListGroup>
          ) : inboxActive ? (
            <InboxView
              entries={inboxEntries}
              present={inboxPresent}
              unlisted={inboxUnlisted}
              searching={searching}
              resetKey={`${search.trim()}\u0000${shownMachines}`}
              activeKey={activeInboxKey}
              headerAccessory={
                <span className="flex min-w-0 items-center gap-1.5">
                  <Badge color="gray" size="compact" className="text-tertiary">
                    Beta
                  </Badge>
                  {machineFilterChip}
                </span>
              }
              headerActions={sidebarOrganizationMenu}
              shelfHost={inboxShelfHost}
              onShortcutOrderChange={updateInboxShortcutKeys}
              handleRef={inboxViewRef}
              renderRow={(entry, context) =>
                entry.source.kind === "remote"
                  ? renderRemoteChatRow(entry.source.chat, false, { entry, context })
                  : entry.source.kind === "bot"
                    ? renderBotInboxRow(entry, entry.source, context)
                    : entry.source.kind === "remoteBot"
                      ? renderRemoteBotInboxRow(entry, entry.source, context)
                      : renderChatRow(entry.source.chat, false, false, { entry, context })
              }
            />
          ) : organized.chatSections.length === 0 ? (
            <SidebarListGroup title={chatListHeader}>
              <EmptyState
                placement="inline"
                title={search.trim() ? "No matches" : "No chats yet"}
                description={
                  search.trim()
                    ? "Try a different search."
                    : "Start a new conversation to see it here."
                }
              />
            </SidebarListGroup>
          ) : (
            organized.chatSections.map((group, index) => (
              <SidebarListGroup
                key={group.id}
                title={
                  index === 0 ? (
                    <SectionHeader
                      label={group.label}
                      accessory={machineFilterChip}
                      actions={sidebarOrganizationMenu}
                    />
                  ) : (
                    <SectionHeader label={group.label} />
                  )
                }
              >
                {group.chats.map((summary) => renderSidebarChat(summary))}
              </SidebarListGroup>
            ))
          )}
        </SidebarList>
      </Sidebar>

      <SidebarModals
        ref={modalsRef}
        contextRef={modalsContextRef}
        editorState={environmentGuards.editorState}
        refusedDesignVersion={refusedDesignVersion}
      />
    </>
  );
}
