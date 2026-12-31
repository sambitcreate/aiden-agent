import { createChatDraft, discardChatDraft } from "../lib/chat-draft";
// Persistent chat shell: workspace switcher + history sidebar + active chat.
// Selection is route-driven (chatId param); the unified sidebar can open chats
// across registered workspaces while WorkspaceProvider tracks execution context.

import { Outlet, useNavigate, useParams, useRouter, useRouterState } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import * as React from "react";
import { Text } from "../components/ui-core";
import { SplitView } from "../components/ui-split-view";
import { toast } from "../components/ui-toast";
import { ChatSidebar } from "../components/chat-sidebar";
import { onNotification } from "../lib/ipc";
import {
  CHAT_TITLE_FADE_OUT_MS,
  CHAT_TITLE_REVEAL_DURATION_MS,
  type ChatTitleRevealEvent,
} from "../lib/chat-title-reveal";
import { queryKeys, useChats } from "../lib/queries";
import { useActiveWorkspace } from "../lib/workspace-context";
import { useWorkspaceTerminal } from "../components/workspace-terminal-provider";
import { DesignChatBody, DesignShell, useDesignChatState } from "../design/design-shell";
import type { Chat, ChatMetadataUpdated, ChatMeta } from "../lib/types";
import { applyChatMetaListUpdate, applyChatMetadataUpdate } from "../shared/chat-metadata-update";
import { useAppendReconciliationRequired } from "../lib/append-reconciliation";
import { withForkLineage } from "../lib/chat-copy-view";
import type { ChatForkSummaryChanged } from "../shared/chat-copy-contract";
import { isStudioPath } from "../shared/studio-routes";
import { isBotsPath, rememberRoute } from "../lib/bot-routes";

const TerminalDrawer = React.lazy(() =>
  import("../components/terminal-drawer").then((module) => ({ default: module.TerminalDrawer })),
);
const DesignWorkbench = React.lazy(() =>
  import("../design/design-layout").then((module) => ({ default: module.DesignWorkbenchSurface })),
);

function DeferredTerminalDrawer() {
  const terminal = useWorkspaceTerminal();
  const active = terminal.open || terminal.requestedOpen || terminal.sessions.length > 0;
  const [mounted, setMounted] = React.useState(active);
  React.useLayoutEffect(() => {
    if (active) setMounted(true);
  }, [active]);
  if (!mounted) return null;
  return (
    <React.Suspense fallback={null}>
      <TerminalDrawer />
    </React.Suspense>
  );
}

export function ChatLayout() {
  const params = useParams({ strict: false }) as { chatId?: string; hostId?: string };
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  // ‹ in the Bots sidebar returns to the last page outside Bots (spec §9). The
  // href is read from the router, not selected, so search-only changes don't re-render the layout.
  const router = useRouter();
  React.useEffect(() => {
    rememberRoute(router.state.location.href);
    return router.subscribe("onResolved", ({ toLocation }) => rememberRoute(toLocation.href));
  }, [router]);
  // The workspace Environment, Quick View and device mini player are hidden, not
  // closed, on Bots pages: the Bot has its own panel, and leaving restores them.
  const botsSurface = isBotsPath(pathname);
  // A paired host's chat is selected separately so its ID never matches a local chat.
  const activeRemoteChat = React.useMemo(
    () =>
      params.hostId && params.chatId ? { hostId: params.hostId, chatId: params.chatId } : null,
    [params.chatId, params.hostId],
  );
  // Every `/host/...` route works on a paired host, never on this Mac's environment.
  const onRemoteHost = Boolean(params.hostId);
  const studioSurface = isStudioPath(pathname);
  const localChatId = activeRemoteChat ? undefined : params.chatId;
  const design = useDesignChatState(localChatId, !onRemoteHost && !studioSurface && !botsSurface);
  // Design mode scopes the sidebar to the chat's workspace until the person
  // chooses ‹ All workspaces for that chat, which holds for this window session
  // or until they choose "Show only <workspace>". Only the person changes this;
  // a scope with no chats in it right now falls back to the full list at render.
  const [scopeClearedChatIds, setScopeClearedChatIds] = React.useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const scopeCleared = Boolean(localChatId && scopeClearedChatIds.has(localChatId));
  const scopeWorkspaceId =
    design.workspaceId && localChatId && !scopeCleared ? design.workspaceId : null;
  const restorableScopeWorkspaceId = design.workspaceId && scopeCleared ? design.workspaceId : null;
  const clearScope = React.useCallback(() => {
    if (!localChatId) return;
    setScopeClearedChatIds((current) => new Set(current).add(localChatId));
  }, [localChatId]);
  const restoreScope = React.useCallback(() => {
    if (!localChatId) return;
    setScopeClearedChatIds((current) => {
      if (!current.has(localChatId)) return current;
      const next = new Set(current);
      next.delete(localChatId);
      return next;
    });
  }, [localChatId]);
  // Leaving design mode forgets the choice, so entering again scopes again.
  React.useEffect(() => {
    if (design.state !== "inactive" || !localChatId) return;
    setScopeClearedChatIds((current) => {
      if (!current.has(localChatId)) return current;
      const next = new Set(current);
      next.delete(localChatId);
      return next;
    });
  }, [design.state, localChatId]);
  const qc = useQueryClient();
  const [titleReveal, setTitleReveal] = React.useState<ChatTitleRevealEvent | null>(null);

  React.useEffect(() => {
    let clearReveal: ReturnType<typeof setTimeout> | undefined;
    const unsubscribe = onNotification<ChatMetadataUpdated>("chats:metadata-updated", (update) => {
      const previousTitle =
        qc.getQueryData<Chat | null>(queryKeys.chat(update.chatId))?.title ??
        qc
          .getQueriesData<ChatMeta[]>({ queryKey: queryKeys.chats })
          .flatMap(([, chats]) => chats ?? [])
          .find((chat) => chat.id === update.chatId)?.title ??
        update.title;
      qc.setQueryData<Chat | null>(queryKeys.chat(update.chatId), (current) => {
        if (!current) return current;
        return applyChatMetadataUpdate(current, update);
      });
      qc.setQueriesData<ChatMeta[]>({ queryKey: queryKeys.chats }, (current) => {
        if (!current) return current;
        return applyChatMetaListUpdate(current, update);
      });
      if (update.title !== previousTitle) {
        const reveal = { chatId: update.chatId, version: update.updatedAt, previousTitle };
        setTitleReveal(reveal);
        clearTimeout(clearReveal);
        clearReveal = setTimeout(
          () => {
            setTitleReveal((current) => (current?.version === reveal.version ? null : current));
          },
          CHAT_TITLE_FADE_OUT_MS + CHAT_TITLE_REVEAL_DURATION_MS + 50,
        );
      }
    });

    return () => {
      unsubscribe();
      clearTimeout(clearReveal);
    };
  }, [qc]);

  // A fork's summary settles in the background; patch its lineage in place so
  // the summary card and held sends follow without a title reveal or refetch.
  React.useEffect(
    () =>
      onNotification<ChatForkSummaryChanged>("chats:fork-summary-changed", (update) => {
        qc.setQueryData<Chat | null>(queryKeys.chat(update.chatId), (current) =>
          current ? withForkLineage(current, update.forkedFrom) : current,
        );
      }),
    [qc],
  );

  return (
    <SplitView
      storageKey="aiden-agent"
      sidebar={
        <ChatSidebar
          activeChatId={activeRemoteChat ? undefined : params.chatId}
          activeRemoteChat={activeRemoteChat}
          titleReveal={titleReveal}
          scopeWorkspaceId={scopeWorkspaceId}
          onClearScope={clearScope}
          restorableScopeWorkspaceId={restorableScopeWorkspaceId}
          onRestoreScope={restoreScope}
        />
      }
      sidebarSize={{ default: 272, min: 236, max: 340 }}
    >
      <DesignShell
        chatId={localChatId}
        design={design}
        suppressed={onRemoteHost || studioSurface || botsSurface}
        renderActiveWorkbench={({ containerRef, onSnapshotChange }) => (
          <React.Suspense fallback={null}>
            <DesignWorkbench
              chatId={localChatId}
              workspaceId={design.workspaceId}
              state={design.state}
              containerRef={containerRef}
              onSnapshotChange={onSnapshotChange}
            />
          </React.Suspense>
        )}
      >
        <div className="flex h-full min-h-0 flex-col">
          <div className="min-h-0 flex-1 overflow-hidden">
            <Outlet />
          </div>
          {pathname === "/profile" ||
          pathname === "/scheduled" ||
          onRemoteHost ||
          studioSurface ||
          (pathname.startsWith("/bots") && !params.chatId) ? null : (
            // The terminal belongs to the chat column, so stacked design mode
            // hides it with the chat body while the canvas shows.
            <DesignChatBody>
              <DeferredTerminalDrawer />
            </DesignChatBody>
          )}
        </div>
      </DesignShell>
    </SplitView>
  );
}

/**
 * Index route: send the user to the most recent chat in the active workspace,
 * or open a renderer-only draft until its first message is saved.
 */
export function ChatIndex() {
  const navigate = useNavigate();
  const { activeId, isLoading } = useActiveWorkspace();
  const chats = useChats(activeId);
  const startedRef = React.useRef(false);
  const appendReconciliationRequired = useAppendReconciliationRequired();

  React.useEffect(() => {
    if (
      appendReconciliationRequired ||
      isLoading ||
      !activeId ||
      chats.isLoading ||
      startedRef.current
    ) {
      return;
    }
    startedRef.current = true;
    const list = chats.data ?? [];
    if (list.length > 0) {
      void navigate({ to: "/chat/$chatId", params: { chatId: list[0].id }, replace: true });
    } else {
      const draft = createChatDraft(activeId);
      void navigate({
        to: "/chat/$chatId",
        params: { chatId: draft.chat.id },
        replace: true,
      }).catch((error: unknown) => {
        discardChatDraft(draft.chat.id);
        startedRef.current = false;
        toast.error(error instanceof Error ? error.message : "Aiden could not open a new chat.");
      });
    }
  }, [
    appendReconciliationRequired,
    isLoading,
    activeId,
    chats.isLoading,
    chats.data,
    navigate,
    chats,
  ]);

  return appendReconciliationRequired ? (
    <div className="flex h-full items-center justify-center p-6" role="status">
      <Text color="secondary">
        Reload Aiden to reconcile the previous message before continuing.
      </Text>
    </div>
  ) : (
    <div className="h-full" />
  );
}
