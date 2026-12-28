// Lightweight transcript slot and index provider for MCP Apps. Keeps the
// sandboxed frame and JSON-RPC host bridge (`./mcp-app-frame`) out of the
// main-window initial JS closure until a chat actually has an MCP App to show.
import * as React from "react";
import { mcpBotCallApps, type McpBotAppCall, type McpAppIndexEntryV1 } from "../shared/mcp-apps";
import { mcpAppsApi } from "../lib/mcp-apps-ipc";
import { readCachedAppearance } from "../lib/appearance-runtime";
import { isTerminalAgentStep, isToolStep, type AgentStep } from "../shared/generation-timeline";

const LazyMcpAppFrame = React.lazy(() =>
  import("./mcp-app-frame").then((m) => ({ default: m.McpAppFrame })),
);

export interface McpAppsTranscript {
  chatId: string;
  /** Sends text as the person's next message, or drafts it while a reply runs. */
  onPrompt?: (text: string) => void;
  followUpBusy: boolean;
}

const McpAppsTranscriptContext = React.createContext<McpAppsTranscript | null>(null);

export function McpAppsTranscriptProvider({
  chatId,
  onPrompt,
  followUpBusy,
  children,
}: McpAppsTranscript & { children: React.ReactNode }) {
  // Listed as the chat opens, so an app the next turn shows counts as live.
  React.useEffect(() => subscribeIndex(chatId, () => undefined), [chatId]);
  const value = React.useMemo(
    () => ({ chatId, onPrompt, followUpBusy }),
    [chatId, followUpBusy, onPrompt],
  );
  return (
    <McpAppsTranscriptContext.Provider value={value}>{children}</McpAppsTranscriptContext.Provider>
  );
}

const indexCache = new Map<string, readonly McpAppIndexEntryV1[]>();
const indexListeners = new Map<string, Set<() => void>>();
const indexLoads = new Map<string, Promise<void>>();
const indexStale = new Set<string>();
/** App ids an open chat had when it was last listed. */
const knownApps = new Map<string, Set<string>>();
/**
 * Apps that appeared while their chat was open: the live turn's, which mount
 * on their own. Anything else (a reopened chat, a chat that changed while the
 * person was elsewhere) waits for a click before it runs or reaches the network.
 */
const liveApps = new Set<string>();
/** Apps the person opened, so scrolling them away and back keeps them running. */
const openedApps = new Set<string>();
let notificationsBound = false;
let notificationsAvailable = true;

export function isMcpAppInitiallyOpened(entryId: string): boolean {
  return (
    openedApps.has(entryId) ||
    (liveApps.has(entryId) && readCachedAppearance()?.inlineVisuals !== "off")
  );
}

export function markMcpAppOpened(entryId: string): void {
  openedApps.add(entryId);
}

export function clearMcpAppLiveState(entryId: string): void {
  openedApps.delete(entryId);
  liveApps.delete(entryId);
}

function loadIndex(chatId: string): Promise<void> {
  const running = indexLoads.get(chatId);
  if (running) {
    // A change landed mid-load: list again once this load settles.
    indexStale.add(chatId);
    return running;
  }
  const load = Promise.resolve()
    .then(() => mcpAppsApi.list(chatId))
    .then((entries) => {
      const list = Array.isArray(entries) ? entries : [];
      const known = knownApps.get(chatId);
      // An app from a turn nobody started here (a Bot's routine, a
      // peer) never mounts on its own, even while its conversation is open.
      if (known)
        for (const entry of list)
          if (!known.has(entry.id) && !entry.unattended) liveApps.add(entry.id);
      knownApps.set(chatId, new Set(list.map((entry) => entry.id)));
      indexCache.set(chatId, list);
    })
    .catch(() => {
      if (!indexCache.has(chatId)) indexCache.set(chatId, []);
    })
    .finally(() => {
      indexLoads.delete(chatId);
      if (indexStale.delete(chatId)) void loadIndex(chatId);
      for (const listener of indexListeners.get(chatId) ?? []) listener();
    });
  indexLoads.set(chatId, load);
  return load;
}

function bindNotifications(): boolean {
  if (!notificationsAvailable) return false;
  if (notificationsBound) return true;
  if (!globalThis.window?.aidenAPI?.ipc) return false;
  try {
    mcpAppsApi.onChanged((event) => {
      if (typeof event?.chatId !== "string") return;
      if (indexListeners.get(event.chatId)?.size) {
        void loadIndex(event.chatId);
        return;
      }
      // Changed while nobody looked: whatever it shows next time is stored, not live.
      indexCache.delete(event.chatId);
      knownApps.delete(event.chatId);
    });
    notificationsBound = true;
    return true;
  } catch {
    // Restricted preloads (e.g. Quick Chat) intentionally omit MCP App channels.
    notificationsAvailable = false;
    return false;
  }
}

/** Forget every chat's apps and listeners; tests start from a cold renderer. */
export function resetMcpAppsForTests(): void {
  indexCache.clear();
  indexListeners.clear();
  indexLoads.clear();
  indexStale.clear();
  knownApps.clear();
  liveApps.clear();
  openedApps.clear();
  notificationsBound = false;
  notificationsAvailable = true;
}

function subscribeIndex(chatId: string, listener: () => void): () => void {
  if (!bindNotifications()) return () => undefined;
  let listeners = indexListeners.get(chatId);
  if (!listeners) indexListeners.set(chatId, (listeners = new Set()));
  listeners.add(listener);
  if (!indexCache.has(chatId)) void loadIndex(chatId);
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0) indexListeners.delete(chatId);
  };
}

const EMPTY_INDEX: readonly McpAppIndexEntryV1[] = [];

function useMcpAppIndex(chatId: string): readonly McpAppIndexEntryV1[] {
  const subscribe = React.useCallback(
    (listener: () => void) => subscribeIndex(chatId, listener),
    [chatId],
  );
  return React.useSyncExternalStore(
    subscribe,
    () => indexCache.get(chatId) ?? EMPTY_INDEX,
    () => EMPTY_INDEX,
  );
}

/** The apps of the tool calls in one activity row, in call order. */
export function McpAppSlot({
  generationId,
  steps,
}: {
  generationId: string | undefined;
  steps: readonly AgentStep[];
}) {
  const transcript = React.useContext(McpAppsTranscriptContext);
  // Only a finished MCP tool call (named `<server>__<tool>`) can have an app.
  const callIds = steps
    .filter(isToolStep)
    .filter((step) => step.toolName.includes("__") && isTerminalAgentStep(step.status))
    .map((step) => step.toolCallId);
  if (!transcript || !generationId || !callIds.length) return null;
  return <McpAppsForCalls transcript={transcript} generationId={generationId} callIds={callIds} />;
}

/**
 * The apps of one Bot turn's finished calls, in call order (the Bot view;
 * its transcript has no generation ids, see `mcpBotCallApps`).
 */
export function McpBotAppSlot({ calls }: { calls: readonly McpBotAppCall[] }) {
  const transcript = React.useContext(McpAppsTranscriptContext);
  if (!transcript || !calls.length) return null;
  return <McpBotApps transcript={transcript} calls={calls} />;
}

function McpBotApps({
  transcript,
  calls,
}: {
  transcript: McpAppsTranscript;
  calls: readonly McpBotAppCall[];
}) {
  const index = useMcpAppIndex(transcript.chatId);
  const apps = mcpBotCallApps(index, calls);
  if (apps.length === 0) return null;
  return (
    <React.Suspense fallback={null}>
      {apps.map((entry) => (
        <LazyMcpAppFrame
          key={entry.id}
          chatId={transcript.chatId}
          entry={entry}
          transcript={transcript}
        />
      ))}
    </React.Suspense>
  );
}

function McpAppsForCalls({
  transcript,
  generationId,
  callIds,
}: {
  transcript: McpAppsTranscript;
  generationId: string;
  callIds: readonly string[];
}) {
  const index = useMcpAppIndex(transcript.chatId);
  const apps: McpAppIndexEntryV1[] = [];
  for (const callId of callIds) {
    const entry = index.find(
      (candidate) => candidate.generationId === generationId && candidate.toolCallId === callId,
    );
    if (entry) apps.push(entry);
  }
  if (apps.length === 0) return null;
  return (
    <React.Suspense fallback={null}>
      {apps.map((entry) => (
        <LazyMcpAppFrame
          key={entry.id}
          chatId={transcript.chatId}
          entry={entry}
          transcript={transcript}
        />
      ))}
    </React.Suspense>
  );
}
