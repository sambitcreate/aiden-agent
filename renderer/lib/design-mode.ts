import * as React from "react";
import {
  clearLoadedDesignChatCaches,
  clearLoadedDesignGlobalCaches,
} from "../design/design-cache-reset";
import { clearDesignElementChips } from "../design/element-chip-store";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { toast } from "../components/ui";
import { ASSISTANT_WORKSPACE_ID } from "../shared/assistant";
import { persistedChatWorkspaceId } from "../shared/chat-workspace";
import type { DesignViewState } from "../shared/design-canvas/canvas-summary";
import { useAppCapabilities } from "./app-capabilities";
import { chatsApi, onNotification } from "./ipc";
import { queryKeys, useChat, useWorkspaces } from "./queries";
import type { Chat, ChatDesignModeChanged, ChatMeta, Workspace } from "./types";

/** Where a design mode change came from; P1 only uses it to name the action. */
export type DesignModeSource = "toggle" | "shortcut" | "slash" | "card";

const DESIGN_MODE_FAILED = "Design mode could not be changed.";

/**
 * Whether this chat can open in design mode: the capability is on and the chat
 * is a project chat, not a Bot, Assistant or feature-owned chat. When the
 * chat's workspace is known it must have a folder or be a No workspace chat,
 * which lives in Aiden's own folder. Main checks the same rules again.
 */
export function designModeAvailable(
  chat: Pick<Chat, "workspaceId" | "botId" | "owner"> | null | undefined,
  capabilities: { designMode: boolean },
  workspace?: Pick<Workspace, "folderPath" | "noWorkspace"> | null,
): boolean {
  if (!capabilities.designMode || !chat) return false;
  if (chat.botId || chat.owner) return false;
  if (persistedChatWorkspaceId(chat.workspaceId) === ASSISTANT_WORKSPACE_ID) return false;
  if (workspace === undefined) return true;
  return Boolean(workspace && (workspace.folderPath || workspace.noWorkspace === true));
}

function withDesignMode<T extends ChatMeta>(chat: T, on: boolean): T {
  if (on) return { ...chat, designMode: true };
  if (chat.designMode === undefined) return chat;
  const { designMode: _cleared, ...rest } = chat;
  return rest as T;
}

/**
 * Write one chat's design mode into every cache that shows it: the open chat
 * and each sidebar list. Only `designMode` changes, so a title or order that
 * landed meanwhile stays as it is.
 */
export function applyDesignModeToCache(qc: QueryClient, chatId: string, on: boolean): void {
  qc.setQueryData<Chat | null>(queryKeys.chat(chatId), (current) =>
    current ? withDesignMode(current, on) : current,
  );
  qc.setQueriesData<ChatMeta[]>({ queryKey: queryKeys.chats }, (current) =>
    Array.isArray(current)
      ? current.map((chat) => (chat.id === chatId ? withDesignMode(chat, on) : chat))
      : current,
  );
}

/** A chat's row in any loaded sidebar list, used until the chat itself loads. */
function listedChat(qc: QueryClient, chatId: string): ChatMeta | undefined {
  for (const [, rows] of qc.getQueriesData<ChatMeta[]>({ queryKey: queryKeys.chats })) {
    if (!Array.isArray(rows)) continue;
    const row = rows.find((chat) => chat?.id === chatId);
    if (row) return row;
  }
  return undefined;
}

// The latest change per chat in this window, shared by every hook instance so
// an older answer or echo never replaces a newer change.
const changesInFlight = new Map<string, number>();
// The newest broadcast that arrived while one of our changes was in flight.
// It is applied once that change settles, so another window's later change is
// never lost; a newer change of ours clears it.
const deferredBroadcasts = new Map<string, boolean>();
// The chat the person just turned design mode on for, and how. The layout
// consumes it once to decide whether it may make room (collapse the sidebar,
// widen the window); a launch, reload, chat switch or broadcast never sets it.
const pendingEntries = new Map<string, DesignModeSource>();

/**
 * Notes an entry the person started outside `set`, such as Enter design mode
 * on Aiden's card (main turns it on), so the layout makes room as it does for
 * the toggle once the change arrives.
 */
export function notePendingDesignEntry(chatId: string, source: DesignModeSource): void {
  pendingEntries.set(chatId, source);
}

/** Forgets a noted entry that did not happen (the card's answer failed). */
export function forgetPendingDesignEntry(chatId: string): void {
  pendingEntries.delete(chatId);
}

/**
 * The source of a design mode entry the person just started for this chat, or
 * null. Reading it clears it, so only one layout pass acts on it.
 */
export function consumePendingDesignEntry(chatId: string): DesignModeSource | null {
  const source = pendingEntries.get(chatId) ?? null;
  pendingEntries.delete(chatId);
  return source;
}

// What each chat's canvas shows on this screen: the frames selected and the
// canvas region's size. The canvas notes it as it changes; a design-mode
// message carries it, so Aiden knows what "this" means and what is in view.
const canvasViews = new Map<string, DesignViewState>();

/** Notes what this chat's canvas shows now, or forgets it once the canvas is gone (null). */
export function noteDesignCanvasView(chatId: string, view: DesignViewState | null): void {
  if (view) canvasViews.set(chatId, view);
  else canvasViews.delete(chatId);
}

/** What this chat's canvas shows on this screen, for the next message; undefined with no canvas. */
export function designCanvasViewFor(chatId: string): DesignViewState | undefined {
  const view = canvasViews.get(chatId);
  return view
    ? {
        selection: [...view.selection],
        ...(view.viewSize ? { viewSize: { ...view.viewSize } } : {}),
      }
    : undefined;
}

/**
 * Runs wherever a confirmed design mode lands for a chat (Phase 4a, S145): a
 * broadcast, a save that answered, or a broadcast deferred behind our own
 * change. Off clears the chat's element chips, which name canvas frames.
 * Optimistic applies and a failed save's revert never call it.
 */
function designModeSettled(chatId: string, on: boolean): void {
  if (!on) {
    clearDesignElementChips(chatId);
    // 5a (N2): the chat's consistency results, and any check still running, go with it.
    clearLoadedDesignChatCaches(chatId);
    // The cached token sets and scans are freed too (S275); the next load reads them again.
    clearLoadedDesignGlobalCaches();
  }
}

/** Apply another window's (or main's echo of our own) design mode change. */
export function applyDesignModeBroadcast(
  qc: QueryClient,
  change: ChatDesignModeChanged | null | undefined,
): void {
  if (typeof change?.chatId !== "string" || typeof change.designMode !== "boolean") return;
  // A change of ours still in flight wins for now; the broadcast lands once it settles.
  if (changesInFlight.has(change.chatId)) {
    deferredBroadcasts.set(change.chatId, change.designMode);
    return;
  }
  applyDesignModeToCache(qc, change.chatId, change.designMode);
  designModeSettled(change.chatId, change.designMode);
}

/**
 * Keep every cache that shows a chat's design mode current with
 * `chats:design-mode-changed`. Mounted once for the app, so a sidebar row
 * stays right even when no chat using design mode is open.
 */
export function useDesignModeBroadcasts(): void {
  const qc = useQueryClient();
  const { designMode } = useAppCapabilities();
  React.useEffect(() => {
    if (!designMode) return;
    return onNotification<ChatDesignModeChanged>("chats:design-mode-changed", (change) =>
      applyDesignModeBroadcast(qc, change),
    );
  }, [designMode, qc]);
}

/**
 * Design mode for one chat. `set` and `toggle` change the layout at once and
 * save in the background; a refused save puts the previous value back and
 * shows one toast. Another window's change arrives through
 * `useDesignModeBroadcasts`, mounted once for the app.
 *
 * `settled` is false only while the chat is still loading and has no sidebar
 * row, so callers can wait instead of flashing the wrong layout.
 */
export function useDesignMode(chatId: string | undefined) {
  const qc = useQueryClient();
  const capabilities = useAppCapabilities();
  const chatQuery = useChat(chatId);
  const workspaces = useWorkspaces();
  // A chat that has not loaded yet still has its sidebar row, which carries
  // `designMode`, so switching chats never shows a guessed layout.
  const loaded = chatId && chatQuery.data?.id === chatId ? chatQuery.data : undefined;
  const chat: ChatMeta | undefined = loaded ?? (chatId ? listedChat(qc, chatId) : undefined);
  const workspace = React.useMemo(() => {
    if (!chat || !workspaces.data) return undefined;
    const id = persistedChatWorkspaceId(chat.workspaceId);
    return workspaces.data.find((entry) => entry.id === id) ?? null;
  }, [chat, workspaces.data]);
  const available = designModeAvailable(chat, capabilities, workspace);
  const on = available && chat?.designMode === true;
  // A finished read with no chat (a draft or a deleted chat) is settled too.
  const settled =
    !capabilities.designMode ||
    !chatId ||
    chat !== undefined ||
    chatQuery.isSuccess ||
    chatQuery.isError;

  const set = React.useCallback(
    (enabled: boolean, source: DesignModeSource) => {
      if (!chatId || !available) return;
      const current =
        qc.getQueryData<Chat | null>(queryKeys.chat(chatId)) ?? listedChat(qc, chatId);
      const previous = current?.designMode === true;
      if (previous === enabled) return;
      if (enabled) pendingEntries.set(chatId, source);
      else pendingEntries.delete(chatId);
      const change = (changesInFlight.get(chatId) ?? 0) + 1;
      changesInFlight.set(chatId, change);
      // This change is newer than anything another window said before it.
      deferredBroadcasts.delete(chatId);
      const isLatest = () => changesInFlight.get(chatId) === change;
      applyDesignModeToCache(qc, chatId, enabled);
      void (async () => {
        try {
          // A read started before this change must not land on top of it.
          // Cancelling puts that read's starting data back, so apply again.
          await qc.cancelQueries({ queryKey: queryKeys.chat(chatId), exact: true });
          if (isLatest()) applyDesignModeToCache(qc, chatId, enabled);
          const saved = await chatsApi.setDesignMode(chatId, enabled, source);
          if (isLatest() && saved) {
            // The store deletes the field when design mode goes off, so off is "not true".
            applyDesignModeToCache(qc, chatId, saved.designMode === true);
            designModeSettled(chatId, saved.designMode === true);
          }
        } catch (error) {
          if (isLatest()) {
            applyDesignModeToCache(qc, chatId, previous);
            toast.error(
              error instanceof Error && error.message ? error.message : DESIGN_MODE_FAILED,
            );
          }
        } finally {
          if (isLatest()) {
            changesInFlight.delete(chatId);
            const deferred = deferredBroadcasts.get(chatId);
            deferredBroadcasts.delete(chatId);
            if (deferred !== undefined) {
              applyDesignModeToCache(qc, chatId, deferred);
              designModeSettled(chatId, deferred);
            }
          }
        }
      })();
    },
    [available, chatId, qc],
  );

  const toggle = React.useCallback(
    (source: DesignModeSource) => {
      if (!chatId) return;
      const current =
        qc.getQueryData<Chat | null>(queryKeys.chat(chatId)) ?? listedChat(qc, chatId);
      set(current?.designMode !== true, source);
    },
    [chatId, qc, set],
  );

  // The workspace the chat lives in, so design mode can scope the sidebar to it.
  const workspaceId = chat ? persistedChatWorkspaceId(chat.workspaceId) : undefined;

  return { available, on, settled, workspaceId, set, toggle };
}

/** What the top-bar toggle and `/design` need to change the open chat's design mode. */
export interface DesignModeControls {
  /** The local chat these controls change; a control for any other chat stays hidden. */
  chatId: string;
  on: boolean;
  set: (enabled: boolean, source: DesignModeSource) => void;
  toggle: (source: DesignModeSource) => void;
}

/**
 * Set by the chat area for the open chat while design mode is available to
 * it, and null otherwise (flag off, a Bot, the Assistant, a feature chat).
 */
export const DesignModeControlsContext = React.createContext<DesignModeControls | null>(null);

/** The open chat's design mode controls, or null when this chat cannot use design mode. */
export function useDesignModeControls(chatId: string | undefined): DesignModeControls | null {
  const controls = React.useContext(DesignModeControlsContext);
  return chatId && controls?.chatId === chatId ? controls : null;
}
