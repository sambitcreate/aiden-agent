import * as React from "react";
import { useQuery } from "@tanstack/react-query";
import { queryKeys } from "./queries";
import type { ChatMeta } from "./types";
import { chatsApi, onNotification } from "./ipc";
import {
  applyChatActivitySnapshot,
  EMPTY_CHAT_ACTIVITY_STATE,
  type ChatActivityState,
} from "./chat-activity";
import { applyChatReadMarkersSnapshot } from "./chat-read-markers";
import {
  filterChatActivitySnapshot,
  parseRawChatActivitySnapshot,
  type RawChatActivitySnapshot,
} from "../shared/chat-activity";
import {
  parseChatReadMarkersSnapshot,
  type ChatReadMarkersSnapshot,
} from "../shared/chat-row-state";
import { parseChatTriageSnapshot, type ChatTriageSnapshot } from "../shared/chat-triage";

function selectChatIds(chats: ChatMeta[]): string[] {
  return chats.map((chat) => chat.id);
}

const activityListeners = new Set<() => void>();
let latestRawActivity: RawChatActivitySnapshot | null = null;
let hasSeededActivitySnapshot = false;
let unsubscribeActivityIpc: (() => void) | null = null;
let activityTeardownScheduled = false;

function notifyActivityListeners(): void {
  for (const listener of activityListeners) listener();
}

function applyRawActivityPayload(payload: unknown): void {
  const next = parseRawChatActivitySnapshot(payload);
  if (!next) return;
  if (latestRawActivity && next.revision < latestRawActivity.revision) return;
  latestRawActivity = next;
  notifyActivityListeners();
}

/** Seeds the singleton activity store from `app:bootstrap` before first render. */
export function seedChatActivitySnapshot(payload: unknown): void {
  const parsed = parseRawChatActivitySnapshot(payload);
  if (!parsed) return;
  if (!latestRawActivity || parsed.revision >= latestRawActivity.revision) {
    latestRawActivity = parsed;
    hasSeededActivitySnapshot = true;
    notifyActivityListeners();
  }
}

/** Resets module-level activity singleton state for isolated unit tests. */
export function resetChatActivityStoreForTests(): void {
  unsubscribeActivityIpc?.();
  unsubscribeActivityIpc = null;
  latestRawActivity = null;
  hasSeededActivitySnapshot = false;
  activityTeardownScheduled = false;
  activityListeners.clear();
}

function subscribeActivityStore(listener: () => void): () => void {
  const wasEmpty = activityListeners.size === 0;
  activityListeners.add(listener);
  if (wasEmpty) {
    unsubscribeActivityIpc = onNotification("chats:activity-changed", applyRawActivityPayload);
    const shouldFetch = !hasSeededActivitySnapshot;
    if (hasSeededActivitySnapshot) {
      queueMicrotask(() => {
        if (activityListeners.size > 0) {
          hasSeededActivitySnapshot = false;
        }
      });
    }
    if (shouldFetch) {
      void chatsApi
        .activitySnapshot()
        .then((payload) => {
          if (activityListeners.size > 0) applyRawActivityPayload(payload);
        })
        .catch(() => {
          // Future activity events still deliver authoritative snapshots.
        });
    }
  }
  return () => {
    activityListeners.delete(listener);
    if (activityListeners.size === 0) {
      unsubscribeActivityIpc?.();
      unsubscribeActivityIpc = null;
      if (!activityTeardownScheduled) {
        activityTeardownScheduled = true;
        queueMicrotask(() => {
          activityTeardownScheduled = false;
          if (activityListeners.size === 0) {
            hasSeededActivitySnapshot = false;
          }
        });
      }
    }
  };
}

function getRawActivitySnapshot(): RawChatActivitySnapshot | null {
  return latestRawActivity;
}

/** Event-driven activity state: single shared IPC subscription, no polling. */
export function useChatActivityState(paneChatId?: string): ChatActivityState {
  const raw = React.useSyncExternalStore(
    subscribeActivityStore,
    getRawActivitySnapshot,
    getRawActivitySnapshot,
  );
  const { data: ids } = useQuery({
    queryKey: queryKeys.chatsIn(undefined),
    queryFn: () => chatsApi.list(),
    enabled: false, // Observe the sidebar's local index, including its initial load.
    select: selectChatIds,
  });
  const lastValidRef = React.useRef<ChatActivityState>(EMPTY_CHAT_ACTIVITY_STATE);
  return React.useMemo(() => {
    if (!raw) return lastValidRef.current;
    const known = new Set(ids);
    if (paneChatId) known.add(paneChatId);
    const snapshot = filterChatActivitySnapshot(raw, known);
    if (!snapshot) return lastValidRef.current;
    const next = applyChatActivitySnapshot(lastValidRef.current, snapshot);
    lastValidRef.current = next;
    return next;
  }, [raw, ids, paneChatId]);
}

export function useActiveChatIds(paneChatId?: string): ReadonlySet<string> {
  return useChatActivityState(paneChatId).activeChatIds;
}

function useNotificationSnapshot(
  channel: string,
  read: () => Promise<unknown>,
  apply: (payload: unknown) => void,
): void {
  React.useEffect(() => {
    let disposed = false;
    const unsubscribe = onNotification(channel, apply);
    void read()
      .then((payload) => {
        if (!disposed) apply(payload);
      })
      .catch(() => {
        // Future notifications still provide authoritative snapshots.
      });
    return () => {
      disposed = true;
      unsubscribe();
    };
  }, [channel, read, apply]);
}

/**
 * Shared read markers. Null until the first snapshot arrives, and unread dots
 * stay hidden while null so a slow read never flashes every chat as unread.
 */
export function useChatReadMarkers(): ChatReadMarkersSnapshot | null {
  const [markers, setMarkers] = React.useState<ChatReadMarkersSnapshot | null>(null);
  const apply = React.useCallback((payload: unknown) => {
    const snapshot = parseChatReadMarkersSnapshot(payload);
    if (snapshot) setMarkers((current) => applyChatReadMarkersSnapshot(current, snapshot));
  }, []);
  useNotificationSnapshot("chats:read-markers-changed", chatsApi.readMarkers, apply);

  return markers;
}

/**
 * Inbox triage (Pin, Done, Snooze) for this Mac's chats. Null until the first
 * snapshot arrives; a late initial read never undoes a newer change event.
 */
export function useChatTriage(): ChatTriageSnapshot | null {
  const [triage, setTriage] = React.useState<ChatTriageSnapshot | null>(null);
  const apply = React.useCallback((payload: unknown) => {
    const snapshot = parseChatTriageSnapshot(payload);
    if (snapshot)
      setTriage((current) =>
        current && snapshot.revision < current.revision ? current : snapshot,
      );
  }, []);
  useNotificationSnapshot("chats:triage-changed", chatsApi.triage, apply);

  return triage;
}
