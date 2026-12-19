// MCP Apps in the transcript: the app an MCP tool declared, shown below that
// tool call's row in a sandboxed frame. Only an app from the turn running now
// mounts on its own; one in a reopened chat waits behind a card. Every effect
// the app asks for (a tool Aiden's approval policy would ask about, a message,
// a link, full screen, a download) waits on Aiden's own UI here; see
// docs/mcp/mcp-apps.md.
import * as React from "react";
import { AppWindow, Download, Maximize2, MessageSquare, Wrench, X } from "lucide-react";
import {
  MCP_APP_DEFAULT_HEIGHT,
  MCP_APP_IFRAME_SANDBOX,
  MCP_APP_REFUSED_TEXT,
  clampMcpAppHeight,
  mcpAppHostContext,
  mcpBotCallApps,
  parseMcpAppDownload,
  type McpBotAppCall,
  type McpAppDisplayMode,
  type McpAppIndexEntryV1,
  type McpAppViewV1,
} from "../shared/mcp-apps";
import { admitGuestPrompt } from "../shared/generative-ui-bridge";
import { createMcpAppHost, McpAppRefusal, type McpAppHost } from "../lib/mcp-app-host";
import { mcpAppsApi, type McpAppToolApproval } from "../lib/mcp-apps-ipc";
import {
  readGenerativeUiTheme,
  subscribeGenerativeUiTheme,
} from "../lib/generative-ui-theme-snapshot";
import { readCachedAppearance } from "../lib/appearance-runtime";
import { useLinkOpener } from "../lib/link-opener-context";
import { isTerminalAgentStep, isToolStep, type AgentStep } from "../shared/generation-timeline";
import { AskCard, ApprovalActions, ApprovalIconTile } from "./approval-card-parts";
import { Button, Callout, Text } from "./ui-core";
import { cn } from "../lib/ui-utils";

// ---------------------------------------------------------------------------
// Which apps a chat has

interface McpAppsTranscript {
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
  return mcpBotCallApps(index, calls).map((entry) => (
    <McpAppFrame key={entry.id} chatId={transcript.chatId} entry={entry} transcript={transcript} />
  ));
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
  return apps.map((entry) => (
    <McpAppFrame key={entry.id} chatId={transcript.chatId} entry={entry} transcript={transcript} />
  ));
}

// ---------------------------------------------------------------------------
// One app

/**
 * What the app asked for that waits on the person, one at a time: a second
 * ask while one shows is refused, never swapped in under the person's cursor.
 */
type McpAppAskRequest =
  | {
      kind: "tool";
      approval: McpAppToolApproval;
      settle(result: Promise<Record<string, unknown>>): void;
    }
  | { kind: "message"; text: string; settle(sent: boolean): void }
  | { kind: "fullscreen" }
  | { kind: "download"; count: number; params: Record<string, unknown>; settle(ok: boolean): void };

type McpAppAsk = McpAppAskRequest & { id: number };

/** How long an ask's confirming button stays off after it appears. */
export const MCP_APP_ASK_ARM_MS = 1000;

const BUSY = "Another request from this app is waiting for the person.";

function settleAsk(ask: McpAppAsk | null): void {
  if (!ask) return;
  if (ask.kind === "tool") ask.settle(Promise.reject(new McpAppRefusal("The person declined.")));
  else if (ask.kind === "message" || ask.kind === "download") ask.settle(false);
}

function hostVersion(): string {
  const version = (globalThis as { __AIDEN_VERSION__?: unknown }).__AIDEN_VERSION__;
  return typeof version === "string" ? version : "desktop";
}

function McpAppFrameImpl({
  chatId,
  entry,
  transcript,
}: {
  chatId: string;
  entry: McpAppIndexEntryV1;
  transcript: McpAppsTranscript;
}) {
  // Only the live turn's app mounts on its own, and not with inline visuals
  // off; a stored one waits behind a card until the person opens it.
  const [opened, setOpened] = React.useState(
    () =>
      openedApps.has(entry.id) ||
      (liveApps.has(entry.id) && readCachedAppearance()?.inlineVisuals !== "off"),
  );
  const [loaded, setLoaded] = React.useState<{ src: string; view: McpAppViewV1 } | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [height, setHeight] = React.useState(MCP_APP_DEFAULT_HEIGHT);
  const [expanded, setExpanded] = React.useState(false);
  const [ask, setAsk] = React.useState<McpAppAsk | null>(null);
  const [armedAskId, setArmedAskId] = React.useState<number | null>(null);
  const armedAskIdRef = React.useRef<number | null>(null);
  const askSeqRef = React.useRef(0);
  const [guestFocused, setGuestFocused] = React.useState(false);
  const askRef = React.useRef<McpAppAsk | null>(null);
  const frameRef = React.useRef<HTMLIFrameElement | null>(null);
  const boxRef = React.useRef<HTMLDivElement | null>(null);
  const sectionRef = React.useRef<HTMLElement | null>(null);
  const hostRef = React.useRef<McpAppHost | null>(null);
  const expandedRef = React.useRef(false);
  const lastMessageAtRef = React.useRef<number | undefined>(undefined);
  const titleId = React.useId();
  const linkOpener = useLinkOpener();
  // Read at request time, so a new opener never restarts the app's session.
  const linkOpenerRef = React.useRef(linkOpener);
  React.useLayoutEffect(() => {
    linkOpenerRef.current = linkOpener;
  }, [linkOpener]);
  const transcriptRef = React.useRef(transcript);
  React.useLayoutEffect(() => {
    transcriptRef.current = transcript;
  }, [transcript]);

  /** Shows an ask, or refuses it (false) while another one waits. */
  const offerAsk = React.useCallback((next: McpAppAskRequest): boolean => {
    if (askRef.current) return false;
    askSeqRef.current += 1;
    const shown = { ...next, id: askSeqRef.current } as McpAppAsk;
    askRef.current = shown;
    armedAskIdRef.current = null;
    setArmedAskId(null);
    setAsk(shown);
    return true;
  }, []);
  const clearAsk = React.useCallback(() => {
    askRef.current = null;
    armedAskIdRef.current = null;
    setArmedAskId(null);
    setAsk(null);
  }, []);
  /** The ask the person is answering, if it is still the one on screen and armed. */
  const takeAsk = React.useCallback(
    (id: number, armed: boolean): McpAppAsk | null => {
      const current = askRef.current;
      if (!current || current.id !== id) return null;
      if (armed && armedAskIdRef.current !== id) return null;
      clearAsk();
      return current;
    },
    [clearAsk],
  );
  const declineAsk = React.useCallback(
    (id: number) => {
      const current = takeAsk(id, false);
      if (current?.kind === "tool")
        void mcpAppsApi
          .dismissTool(chatId, entry.id, current.approval.approvalId)
          .catch(() => undefined);
      settleAsk(current);
    },
    [chatId, entry.id, takeAsk],
  );

  // A new ask's confirming button waits a moment, so a click meant for
  // something else never lands on it.
  React.useEffect(() => {
    if (!ask) return;
    const timer = setTimeout(() => {
      armedAskIdRef.current = ask.id;
      setArmedAskId(ask.id);
    }, MCP_APP_ASK_ARM_MS);
    return () => clearTimeout(timer);
  }, [ask]);

  React.useEffect(() => {
    if (!opened) {
      setLoaded(null);
      setExpanded(false);
      return;
    }
    let cancelled = false;
    setError(null);
    mcpAppsApi
      .open(chatId, entry.id)
      .then((result) => {
        if (!cancelled) setLoaded(result);
      })
      .catch((cause: unknown) => {
        if (!cancelled)
          setError(cause instanceof Error ? cause.message : "Could not load this app.");
      });
    return () => {
      cancelled = true;
    };
  }, [chatId, entry.id, opened]);

  // The host session lives as long as this document; a new document starts a new one.
  React.useEffect(() => {
    if (!loaded) return;
    const { view } = loaded;
    const hostContext = () => {
      const theme = readGenerativeUiTheme();
      const displayMode: McpAppDisplayMode = expandedRef.current ? "fullscreen" : "inline";
      return mcpAppHostContext({
        theme: theme.colorScheme,
        vars: theme.vars,
        displayMode,
        width: boxRef.current?.clientWidth ?? 0,
        tool: view.tool,
        locale: navigator.language,
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      });
    };
    const host = createMcpAppHost({
      view,
      hostVersion: hostVersion(),
      post: (message) => frameRef.current?.contentWindow?.postMessage(message, "*"),
      hostContext,
      callTool: async (name, args) => {
        if (askRef.current) throw new McpAppRefusal(BUSY);
        const outcome = await mcpAppsApi.callTool(chatId, entry.id, name, args);
        if (outcome.status === "result") return outcome.result;
        if (outcome.status === "refused") {
          // The rule or hook shows here, in Aiden; the app learns only that it was refused.
          setError(outcome.notice);
          throw new McpAppRefusal(MCP_APP_REFUSED_TEXT);
        }
        // Aiden's approval policy would ask: its card asks the person first.
        return new Promise<Record<string, unknown>>((resolve, reject) => {
          const shown = offerAsk({
            kind: "tool",
            approval: outcome.approval,
            settle: (result) => void result.then(resolve, reject),
          });
          if (shown) return;
          void mcpAppsApi
            .dismissTool(chatId, entry.id, outcome.approval.approvalId)
            .catch(() => undefined);
          reject(new McpAppRefusal(BUSY));
        });
      },
      readResource: (uri) => mcpAppsApi.readResource(chatId, entry.id, uri),
      openLink: async (url) => {
        // Aiden's link prompt shows the address; the person's choice opens it.
        if (!linkOpenerRef.current.openLink(url, { forcePrompt: true }))
          throw new McpAppRefusal("Aiden could not open that link.");
      },
      sendMessage: (text) => {
        if (!transcriptRef.current.onPrompt)
          return Promise.reject(
            new McpAppRefusal("This conversation cannot accept messages from apps."),
          );
        const decision = admitGuestPrompt({
          text,
          now: performance.now(),
          lastAcceptedAt: lastMessageAtRef.current,
        });
        if (decision.action !== "confirm")
          return Promise.reject(new McpAppRefusal("The message was not offered to the person."));
        lastMessageAtRef.current = performance.now();
        return new Promise<void>((resolve, reject) => {
          const shown = offerAsk({
            kind: "message",
            text: decision.text,
            settle: (sent) =>
              sent ? resolve() : reject(new McpAppRefusal("The person dismissed the message.")),
          });
          if (!shown) reject(new McpAppRefusal(BUSY));
        });
      },
      updateModelContext: (params) => mcpAppsApi.updateModelContext(chatId, entry.id, params),
      requestDisplayMode: async (mode) => {
        // Full screen waits on the person's click; the app hears through host context.
        if (mode === "fullscreen" && !expandedRef.current && !offerAsk({ kind: "fullscreen" }))
          throw new McpAppRefusal(BUSY);
        if (mode === "inline" && expandedRef.current) setExpanded(false);
        return expandedRef.current ? "fullscreen" : "inline";
      },
      downloadFile: (params) => {
        const files = parseMcpAppDownload(params);
        if (!files)
          return Promise.reject(
            new McpAppRefusal("Only embedded files within Aiden's size limit can be saved."),
          );
        return new Promise<void>((resolve, reject) => {
          const shown = offerAsk({
            kind: "download",
            count: files.length,
            params,
            settle: (ok) => (ok ? resolve() : reject(new McpAppRefusal("The person declined."))),
          });
          if (!shown) reject(new McpAppRefusal(BUSY));
        });
      },
      onSize: ({ height: next }) => {
        if (next !== undefined) setHeight(clampMcpAppHeight(next));
      },
      onRequestTeardown: () => {
        openedApps.delete(entry.id);
        liveApps.delete(entry.id);
        setLoaded(null);
        setExpanded(false);
        setOpened(false);
      },
    });
    hostRef.current = host;
    const receive = (event: MessageEvent) => {
      const guest = frameRef.current?.contentWindow;
      // A detached frame has no window; never let a sourceless message match.
      if (!guest || event.source !== guest) return;
      host.receive(event.data);
    };
    window.addEventListener("message", receive);
    const unsubscribeTheme = subscribeGenerativeUiTheme(() => host.updateHostContext());
    const box = boxRef.current;
    let lastWidth = box?.clientWidth ?? 0;
    const resize =
      box && typeof ResizeObserver === "function"
        ? // eslint-disable-next-line no-restricted-syntax -- Imperative iframe postMessage host-context update; avoids unnecessary flushSync.
          new ResizeObserver(() => {
            const width = box.clientWidth;
            if (Math.abs(width - lastWidth) < 8) return;
            lastWidth = width;
            host.updateHostContext();
          })
        : undefined;
    if (box) resize?.observe(box);
    return () => {
      window.removeEventListener("message", receive);
      unsubscribeTheme();
      resize?.disconnect();
      host.dispose();
      hostRef.current = null;
      const waiting = askRef.current;
      if (waiting) declineAsk(waiting.id);
    };
  }, [chatId, declineAsk, entry.id, loaded, offerAsk]);

  React.useEffect(() => {
    expandedRef.current = expanded;
    hostRef.current?.updateHostContext();
  }, [expanded]);

  // Expanded, the same section (and frame, so the app keeps its state) moves to the top layer.
  React.useLayoutEffect(() => {
    const section = sectionRef.current;
    if (!section || !expanded) return;
    const onToggle = () => {
      if (!section.matches(":popover-open")) setExpanded(false);
    };
    section.addEventListener("toggle", onToggle);
    try {
      section.showPopover();
    } catch {
      setExpanded(false);
    }
    return () => {
      section.removeEventListener("toggle", onToggle);
      if (section.matches(":popover-open")) section.hidePopover();
    };
  }, [expanded]);

  // Keyboard focus inside the guest is drawn on the box, as for inline visuals.
  React.useEffect(() => {
    let lastTabAt = Number.NEGATIVE_INFINITY;
    const noteTab = (event: KeyboardEvent) => {
      if (event.key === "Tab") lastTabAt = performance.now();
    };
    const noteBlur = () => {
      if (document.activeElement === frameRef.current && performance.now() - lastTabAt <= 500)
        setGuestFocused(true);
    };
    const clear = () => setGuestFocused(false);
    document.addEventListener("keydown", noteTab, true);
    window.addEventListener("blur", noteBlur);
    window.addEventListener("focus", clear);
    document.addEventListener("focusin", clear);
    return () => {
      document.removeEventListener("keydown", noteTab, true);
      window.removeEventListener("blur", noteBlur);
      window.removeEventListener("focus", clear);
      document.removeEventListener("focusin", clear);
    };
  }, []);

  // Each confirming button answers only the ask it was drawn for.
  const allowTool = React.useCallback(
    (id: number) => {
      const current = takeAsk(id, true);
      if (current?.kind !== "tool") return;
      current.settle(
        mcpAppsApi.confirmTool(chatId, entry.id, current.approval.approvalId).then((outcome) => {
          if (outcome.status === "result") return outcome.result;
          if (outcome.status === "refused") {
            // The rule or hook shows here, in Aiden; the app learns only that it was refused.
            setError(outcome.notice);
            throw new McpAppRefusal(MCP_APP_REFUSED_TEXT);
          }
          throw new McpAppRefusal("The tool still needs approval.");
        }),
      );
    },
    [chatId, entry.id, takeAsk],
  );

  const sendMessage = React.useCallback(
    (id: number) => {
      const current = takeAsk(id, true);
      if (current?.kind !== "message") return;
      transcriptRef.current.onPrompt?.(current.text);
      current.settle(true);
    },
    [takeAsk],
  );

  const goFullscreen = React.useCallback(
    (id: number) => {
      if (takeAsk(id, true)?.kind === "fullscreen") setExpanded(true);
    },
    [takeAsk],
  );

  const saveFiles = React.useCallback(
    (id: number) => {
      const current = takeAsk(id, true);
      if (current?.kind !== "download") return;
      void mcpAppsApi.download(chatId, entry.id, current.params).then(
        (result) => current.settle(result.saved > 0),
        (cause: unknown) => {
          current.settle(false);
          setError(cause instanceof Error ? cause.message : "Could not save the file.");
        },
      );
    },
    [chatId, entry.id, takeAsk],
  );

  const appTitle = entry.title || entry.serverName;

  if (!opened) {
    return (
      <section
        role="group"
        aria-label={`${appTitle} app`}
        className="aiden-inline-visual-followup"
        data-mcp-app={entry.id}
        data-mcp-app-closed=""
      >
        <AppWindow className="size-4 shrink-0 text-secondary" aria-hidden="true" />
        <Text variant="small" color="secondary" className="min-w-0 flex-1 truncate">
          {appTitle} · {entry.serverName}
        </Text>
        <Button
          size="small"
          variant="filled"
          onClick={() => {
            openedApps.add(entry.id);
            setOpened(true);
          }}
        >
          Open app
        </Button>
      </section>
    );
  }

  return (
    <section
      ref={sectionRef}
      popover="auto"
      role={expanded ? "dialog" : "figure"}
      aria-modal={expanded || undefined}
      aria-labelledby={titleId}
      className={cn(
        "aiden-html-artifact-popover aiden-inline-visual group/visual relative min-w-0 p-0 text-primary",
        expanded &&
          "flex max-w-none flex-col overflow-hidden rounded-dialog bg-popover shadow-modal",
      )}
      data-mcp-app={entry.id}
      data-html-artifact-expanded={expanded || undefined}
    >
      {expanded ? (
        <div className="flex min-h-14 shrink-0 items-center gap-2 border-b border-separator px-5 py-3">
          <h2 id={titleId} className="min-w-0 flex-1 truncate text-heading2 font-semibold">
            {appTitle}
          </h2>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label={`Close ${appTitle}`}
            onClick={() => setExpanded(false)}
          >
            <X aria-hidden="true" />
          </Button>
        </div>
      ) : null}
      {error && loaded ? (
        <Callout color="red" role="alert" className="mb-2">
          <Text variant="small" color="red">
            {error}
          </Text>
        </Callout>
      ) : null}
      <div
        ref={boxRef}
        className={cn(expanded ? "min-h-0 flex-1" : "aiden-inline-visual-frame")}
        data-inline-visual-frame=""
        data-guest-focused={guestFocused || undefined}
        style={expanded ? undefined : { height }}
      >
        {loaded ? (
          <iframe
            ref={frameRef}
            title={appTitle}
            sandbox={MCP_APP_IFRAME_SANDBOX}
            allow="camera 'none'; microphone 'none'; geolocation 'none'; clipboard-read 'none'; clipboard-write 'none'; display-capture 'none'"
            src={loaded.src}
            referrerPolicy="no-referrer"
            className="block h-full w-full border-0 bg-transparent"
          />
        ) : error ? (
          <Callout color="red" role="alert" className="h-full justify-center">
            <Text variant="small" color="red">
              {error}
            </Text>
          </Callout>
        ) : (
          <div className="h-full w-full rounded-card bg-well" aria-busy="true">
            <span className="sr-only">Loading app…</span>
          </div>
        )}
      </div>
      {ask?.kind === "tool" ? (
        <AskCard
          label={`${appTitle} wants to use a tool`}
          className="mt-2"
          tile={<ApprovalIconTile icon={Wrench} />}
          eyebrow={`${appTitle} · ${ask.approval.serverName}`}
          title={`Run ${ask.approval.tool.title ?? ask.approval.tool.name}?`}
          actions={
            <ApprovalActions
              disabled={false}
              onDeny={() => declineAsk(ask.id)}
              allowLabel="Run"
              allowDisabled={armedAskId !== ask.id}
              onAllow={() => allowTool(ask.id)}
            />
          }
        >
          {ask.approval.tool.description ? (
            <Text variant="small" color="secondary" as="p" className="mt-2 text-balance">
              {ask.approval.tool.description}
            </Text>
          ) : null}
          {/* Every argument, as main will send it: larger calls never reach a card. */}
          <pre
            className="mt-3 max-h-48 overflow-auto rounded-card bg-well p-3 text-left font-mono text-mini break-all whitespace-pre-wrap text-secondary"
            data-mcp-app-arguments=""
          >
            {ask.approval.arguments}
          </pre>
        </AskCard>
      ) : ask ? (
        // Aiden's own UI, outside the guest: the only way the app's ask goes through.
        <div
          role="group"
          aria-label={`Request from ${appTitle}`}
          className="aiden-inline-visual-followup"
          data-mcp-app-ask={ask.kind}
        >
          {ask.kind === "message" ? (
            <MessageSquare className="size-4 shrink-0 text-secondary" aria-hidden="true" />
          ) : ask.kind === "download" ? (
            <Download className="size-4 shrink-0 text-secondary" aria-hidden="true" />
          ) : (
            <Maximize2 className="size-4 shrink-0 text-secondary" aria-hidden="true" />
          )}
          <Text variant="small" color="secondary" className="min-w-0 flex-1" aria-live="polite">
            {ask.kind === "message" ? (
              <>
                <span className="sr-only">Message suggested by {appTitle}: </span>
                {/* The whole message, as it would be sent: nothing clipped. */}
                <span
                  className="block max-h-48 overflow-auto break-words whitespace-pre-wrap"
                  data-mcp-app-message=""
                >
                  “{ask.text}”
                </span>
              </>
            ) : ask.kind === "download" ? (
              `${appTitle} wants to save ${ask.count === 1 ? "a file" : `${ask.count} files`}.`
            ) : (
              `${appTitle} asks to go full screen.`
            )}
          </Text>
          <Button
            size="small"
            variant="accent"
            disabled={armedAskId !== ask.id}
            onClick={() =>
              ask.kind === "message"
                ? sendMessage(ask.id)
                : ask.kind === "download"
                  ? saveFiles(ask.id)
                  : goFullscreen(ask.id)
            }
          >
            {ask.kind === "message"
              ? transcript.followUpBusy
                ? "Add to draft"
                : "Send"
              : ask.kind === "download"
                ? "Save…"
                : "Full screen"}
          </Button>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label="Dismiss"
            onClick={() => declineAsk(ask.id)}
          >
            <X aria-hidden="true" />
          </Button>
        </div>
      ) : null}
      {expanded ? null : (
        <div className="aiden-inline-visual-caption" data-inline-visual-caption="">
          <Text id={titleId} variant="small" color="tertiary" className="min-w-0 flex-1 truncate">
            {appTitle} · {entry.serverName}
          </Text>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label={`Expand ${appTitle}`}
            disabled={!loaded}
            onClick={() => setExpanded(true)}
          >
            <Maximize2 aria-hidden="true" />
          </Button>
        </div>
      )}
    </section>
  );
}

export const McpAppFrame = React.memo(McpAppFrameImpl);
