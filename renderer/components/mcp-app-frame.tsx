// MCP Apps in the transcript: the app an MCP tool declared, shown below that
// tool call's row in a sandboxed frame. Every effect the app asks for (a tool
// that is not read-only, a message, a link, full screen, a download) waits on
// Aiden's own UI here; see docs/mcp/mcp-apps.md.
import * as React from "react";
import { AppWindow, Download, Maximize2, MessageSquare, Wrench, X } from "lucide-react";
import {
  MCP_APP_DEFAULT_HEIGHT,
  MCP_APP_IFRAME_SANDBOX,
  clampMcpAppHeight,
  mcpAppHostContext,
  parseMcpAppDownload,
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
let notificationsBound = false;

function loadIndex(chatId: string): Promise<void> {
  const running = indexLoads.get(chatId);
  if (running) return running;
  const load = Promise.resolve()
    .then(() => mcpAppsApi.list(chatId))
    .then((entries) => {
      indexCache.set(chatId, Array.isArray(entries) ? entries : []);
    })
    .catch(() => {
      indexCache.set(chatId, []);
    })
    .finally(() => {
      indexLoads.delete(chatId);
      for (const listener of indexListeners.get(chatId) ?? []) listener();
    });
  indexLoads.set(chatId, load);
  return load;
}

function bindNotifications(): void {
  if (notificationsBound || !globalThis.window?.aidenAPI?.ipc) return;
  notificationsBound = true;
  mcpAppsApi.onChanged((event) => {
    if (typeof event?.chatId !== "string") return;
    if (indexListeners.get(event.chatId)?.size) void loadIndex(event.chatId);
    else indexCache.delete(event.chatId);
  });
}

const EMPTY_INDEX: readonly McpAppIndexEntryV1[] = [];

function useMcpAppIndex(chatId: string): readonly McpAppIndexEntryV1[] {
  const subscribe = React.useCallback(
    (listener: () => void) => {
      bindNotifications();
      let listeners = indexListeners.get(chatId);
      if (!listeners) indexListeners.set(chatId, (listeners = new Set()));
      listeners.add(listener);
      if (!indexCache.has(chatId)) void loadIndex(chatId);
      return () => {
        listeners.delete(listener);
      };
    },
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

/** What the app asked for that waits on the person, one at a time. */
type McpAppAsk =
  | {
      kind: "tool";
      approval: McpAppToolApproval;
      name: string;
      args: Record<string, unknown>;
      settle(result: Promise<Record<string, unknown>>): void;
    }
  | { kind: "message"; text: string; settle(sent: boolean): void }
  | { kind: "fullscreen" }
  | { kind: "download"; count: number; params: Record<string, unknown>; settle(ok: boolean): void };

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
  // Inline visuals off: the app waits behind a card until the person opens it.
  const [opened, setOpened] = React.useState(() => readCachedAppearance()?.inlineVisuals !== "off");
  const [loaded, setLoaded] = React.useState<{ src: string; view: McpAppViewV1 } | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [height, setHeight] = React.useState(MCP_APP_DEFAULT_HEIGHT);
  const [expanded, setExpanded] = React.useState(false);
  const [ask, setAsk] = React.useState<McpAppAsk | null>(null);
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

  const replaceAsk = React.useCallback((next: McpAppAsk | null) => {
    settleAsk(askRef.current);
    askRef.current = next;
    setAsk(next);
  }, []);
  const clearAsk = React.useCallback(() => {
    askRef.current = null;
    setAsk(null);
  }, []);

  React.useEffect(() => {
    if (!opened) return;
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
        const outcome = await mcpAppsApi.callTool(chatId, entry.id, name, args, false);
        if (outcome.status === "result") return outcome.result;
        // Not read-only: Aiden's approval card asks the person first.
        return new Promise<Record<string, unknown>>((resolve, reject) => {
          replaceAsk({
            kind: "tool",
            approval: outcome.approval,
            name,
            args,
            settle: (result) => void result.then(resolve, reject),
          });
        });
      },
      readResource: (uri) => mcpAppsApi.readResource(chatId, entry.id, uri),
      openLink: async (url) => {
        // Aiden's link prompt shows the address; the person's choice opens it.
        if (!linkOpenerRef.current.openLink(url, { forcePrompt: true }))
          throw new McpAppRefusal("Aiden could not open that link.");
      },
      sendMessage: (text) => {
        const decision = admitGuestPrompt({
          text,
          now: performance.now(),
          lastAcceptedAt: lastMessageAtRef.current,
        });
        if (decision.action !== "confirm")
          return Promise.reject(new McpAppRefusal("The message was not offered to the person."));
        lastMessageAtRef.current = performance.now();
        return new Promise<void>((resolve, reject) => {
          replaceAsk({
            kind: "message",
            text: decision.text,
            settle: (sent) =>
              sent ? resolve() : reject(new McpAppRefusal("The person dismissed the message.")),
          });
        });
      },
      updateModelContext: (params) => mcpAppsApi.updateModelContext(chatId, entry.id, params),
      requestDisplayMode: async (mode) => {
        // Full screen waits on the person's click; the app hears through host context.
        if (mode === "fullscreen" && !expandedRef.current) replaceAsk({ kind: "fullscreen" });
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
          replaceAsk({
            kind: "download",
            count: files.length,
            params,
            settle: (ok) => (ok ? resolve() : reject(new McpAppRefusal("The person declined."))),
          });
        });
      },
      onSize: ({ height: next }) => {
        if (next !== undefined) setHeight(clampMcpAppHeight(next));
      },
      onRequestTeardown: () => setOpened(false),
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
        ? new ResizeObserver(() => {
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
      settleAsk(askRef.current);
      askRef.current = null;
      setAsk(null);
    };
  }, [chatId, entry.id, loaded, replaceAsk]);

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

  const allowTool = React.useCallback(() => {
    const current = askRef.current;
    if (current?.kind !== "tool") return;
    clearAsk();
    current.settle(
      mcpAppsApi
        .callTool(chatId, entry.id, current.name, current.args, true)
        .then((outcome) =>
          outcome.status === "result"
            ? outcome.result
            : Promise.reject(new McpAppRefusal("The tool still needs approval.")),
        ),
    );
  }, [chatId, clearAsk, entry.id]);

  const sendMessage = React.useCallback(() => {
    const current = askRef.current;
    if (current?.kind !== "message") return;
    clearAsk();
    transcriptRef.current.onPrompt?.(current.text);
    current.settle(true);
  }, [clearAsk]);

  const saveFiles = React.useCallback(() => {
    const current = askRef.current;
    if (current?.kind !== "download") return;
    clearAsk();
    void mcpAppsApi.download(chatId, entry.id, current.params).then(
      (result) => current.settle(result.saved > 0),
      (cause: unknown) => {
        current.settle(false);
        setError(cause instanceof Error ? cause.message : "Could not save the file.");
      },
    );
  }, [chatId, clearAsk, entry.id]);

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
        <Button size="small" variant="filled" onClick={() => setOpened(true)}>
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
          <h2 className="min-w-0 flex-1 truncate text-heading2 font-semibold">{appTitle}</h2>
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
              onDeny={() => replaceAsk(null)}
              allowLabel="Run"
              onAllow={allowTool}
            />
          }
        >
          {ask.approval.tool.description ? (
            <Text variant="small" color="secondary" as="p" className="mt-2 text-balance">
              {ask.approval.tool.description}
            </Text>
          ) : null}
          <pre className="mt-3 max-h-48 overflow-auto rounded-card bg-well p-3 text-left font-mono text-mini text-secondary">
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
                <span className="line-clamp-3 break-words" title={ask.text}>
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
            onClick={
              ask.kind === "message"
                ? sendMessage
                : ask.kind === "download"
                  ? saveFiles
                  : () => {
                      clearAsk();
                      setExpanded(true);
                    }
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
            onClick={() => replaceAsk(null)}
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
