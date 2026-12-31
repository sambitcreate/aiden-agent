// Must stay the first import: it selects TanStack Router's client behaviour.
import "./test-env";
import assert from "node:assert/strict";
import { isServer } from "@tanstack/router-core/isServer";
import { Window } from "happy-dom";
import { invalidateBotCanonicalPhotos } from "../../lib/bot-canonical-photo-cache";
import { resetBotLiveViewsForTests } from "../../lib/use-bot-live";
import { defaultBotRulesView } from "../../shared/bot-rules";
import { DEFAULT_BOT_COMPUTERS_SETTINGS } from "../../shared/bot-computers";

// With the router's server build, routed pages never follow a navigation and
// tests that navigate pass while showing the wrong page. Fail loudly instead.
// (Its types describe the browser build; under Node it is the server one.)
if ((isServer as boolean | undefined) === true) {
  throw new Error(
    "Bot UI tests loaded TanStack Router's server build. Import ./test-dom (which loads ./test-env) before anything that imports the router.",
  );
}

const GLOBAL_KEYS = [
  "window",
  "document",
  "navigator",
  "Node",
  "Element",
  "HTMLElement",
  "HTMLInputElement",
  "HTMLTextAreaElement",
  "HTMLButtonElement",
  "HTMLAnchorElement",
  "HTMLImageElement",
  "HTMLDivElement",
  "HTMLSpanElement",
  "HTMLFormElement",
  "SVGElement",
  "Text",
  "DocumentFragment",
  "ShadowRoot",
  "NodeFilter",
  "Event",
  "KeyboardEvent",
  "MouseEvent",
  "PointerEvent",
  "FocusEvent",
  "InputEvent",
  "CustomEvent",
  "MutationObserver",
  "ResizeObserver",
  "DOMRect",
  "getComputedStyle",
  "scrollTo",
  "requestAnimationFrame",
  "cancelAnimationFrame",
  "matchMedia",
  "localStorage",
  "sessionStorage",
  "FileReader",
  "Blob",
  "File",
] as const;

/**
 * Installs one happy-dom window as the global DOM so Testing Library can mount
 * Bot components under `tsx --test`. Import this module before
 * `@testing-library/react`; the install is idempotent per process.
 */
export function installBotTestDom(): Window {
  const holder = globalThis as { __aidenBotTestWindow?: Window };
  if (holder.__aidenBotTestWindow) return holder.__aidenBotTestWindow;
  // Tests never load network resources; a pending fetch would keep the
  // test process alive after its last test.
  const window = new Window({
    url: "http://localhost/",
    settings: {
      disableJavaScriptFileLoading: true,
      disableJavaScriptEvaluation: true,
      disableCSSFileLoading: true,
      disableIframePageLoading: true,
      handleDisabledFileLoadingAsSuccess: true,
    },
  });
  const source = window as unknown as Record<string, unknown>;
  for (const key of GLOBAL_KEYS) {
    const value = source[key];
    if (value === undefined) continue;
    Object.defineProperty(globalThis, key, {
      configurable: true,
      writable: true,
      value:
        typeof value === "function" && /^[a-z]/u.test(key)
          ? (value as (...args: unknown[]) => unknown).bind(window)
          : value,
    });
  }
  Object.defineProperty(globalThis, "self", { configurable: true, writable: true, value: window });
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  holder.__aidenBotTestWindow = window;
  return window;
}

/** Answers for reads every Bot surface makes, unless a test overrides them. */
const BOT_TEST_IPC_DEFAULTS: Record<string, (...args: unknown[]) => unknown> = {
  "bots:pendingChanges:retired": () => [],
  "bots:chatPlaces": () => ({ places: [], available: [], enabled: true }),
  "bots:startedChats": () => [],
  "bots:routineModels:resumeStatus": () => ({ requiresUnknownCostAcknowledgement: false }),
  "bots:openWork:snapshot": (input) => ({
    botId: String((input as { botId?: unknown })?.botId ?? "bot-test"),
    revision: "empty",
    items: [],
    undo: [],
  }),
  "bots:connectorWatches:list": () => ({ supported: true, templates: [], watches: [] }),
  "bots:getCanonicalPhoto": () => null,
  // The model picker reads custom connection artwork from the providers list.
  "providers:list": () => [],
  // A Bot whose browser isn't reachable: the panel shows no Browser tab.
  "bots:browser:workspace": () => null,
  // Profile → Rules: a Bot nobody has changed the rules of.
  "bots:rules:get": (botId) => defaultBotRulesView(String(botId)),
  // Bot computers on a Mac that never chose Set up (asked only with the botComputers capability).
  "botComputers:status": () => ({
    setup: { kind: "not_set_up" },
    settings: { ...DEFAULT_BOT_COMPUTERS_SETTINGS },
    diskUsedBytes: 0,
    vms: [],
    computers: [],
    requirements: {
      downloadBytes: 3_221_225_472,
      baseDiskBytes: 8_000_000_000,
      setupFreeBytes: 20_401_094_656,
      memoryPerComputerBytes: 4 * 1024 ** 3,
      baseVersion: "13",
    },
  }),
};

export interface BotTestIpcCall {
  channel: string;
  args: unknown[];
}

/**
 * Replaces the preload IPC bridge with an in-memory fake. Each invoke is
 * recorded in order and answered by `handlers[channel]`; an unhandled channel
 * rejects the way Electron does for a missing `ipcMain.handle`.
 */
type NotificationListener = (payload: unknown) => void;
const notificationListeners = new Map<string, Set<NotificationListener>>();

/** Pushes a main-to-renderer notification (for example `bots:live:event`) to the mounted tree. */
export function emitBotTestNotification(channel: string, payload: unknown): void {
  for (const listener of notificationListeners.get(channel) ?? []) listener(payload);
}

export function installBotTestIpc(
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
): BotTestIpcCall[] {
  const calls: BotTestIpcCall[] = [];
  notificationListeners.clear();
  // The photo cache is process-wide; a photo cached by an earlier test must not answer this one.
  invalidateBotCanonicalPhotos();
  // So are the remembered live views: a conversation from an earlier test must not open this one.
  resetBotLiveViewsForTests();
  (window as unknown as { aidenAPI: unknown }).aidenAPI = {
    ipc: {
      invoke: async (channel: string, ...args: unknown[]) => {
        calls.push({ channel, args });
        const handler = handlers[channel] ?? BOT_TEST_IPC_DEFAULTS[channel];
        if (!handler) {
          if (channel === "chats:getWindow" && handlers["chats:get"]) {
            const raw = (await handlers["chats:get"](args[0])) as {
              chat?: {
                messages?: Array<{ id: string }>;
                updatedAt?: number;
                [key: string]: unknown;
              } | null;
              imageArtifactRecoveryPending?: boolean;
              imageArtifactRecoveryUnavailable?: boolean;
              reconciliation?: unknown;
            } | null;
            if (!raw || typeof raw !== "object") return raw;
            const chat = raw.chat ?? null;
            const allMessages = Array.isArray(chat?.messages) ? chat.messages : [];
            const req = (args[1] ?? {}) as {
              before?: string;
              after?: string;
              around?: string;
              edge?: "oldest" | "newest";
              limit?: number;
            };
            const limit = Math.max(1, Math.min(200, req.limit ?? 50));
            let start = Math.max(0, allMessages.length - limit);
            let end = allMessages.length;
            if (req.before) {
              const idx = allMessages.findIndex((m) => m.id === req.before);
              end = idx > 0 ? idx : 0;
              start = Math.max(0, end - limit);
            } else if (req.after) {
              const idx = allMessages.findIndex((m) => m.id === req.after);
              start = idx >= 0 && idx < allMessages.length - 1 ? idx + 1 : allMessages.length;
              end = Math.min(allMessages.length, start + limit);
            } else if (req.around) {
              const idx = allMessages.findIndex((m) => m.id === req.around);
              if (idx >= 0) {
                start = Math.max(0, idx - Math.floor(limit / 2));
                end = Math.min(allMessages.length, start + limit);
                if (end - start < limit) start = Math.max(0, end - limit);
              }
            } else if (req.edge === "oldest") {
              start = 0;
              end = Math.min(allMessages.length, limit);
            }
            return {
              ...raw,
              chat: chat ? { ...chat, messages: allMessages.slice(start, end) } : null,
              hasOlder: start > 0,
              hasNewer: end < allMessages.length,
              totalMessageCount: allMessages.length,
              windowStartIndex: start,
              revision: `${chat?.updatedAt ?? 0}:${allMessages.length}`,
            };
          }
          throw new Error(
            `Error invoking remote method '${channel}': Error: No handler registered for '${channel}'`,
          );
        }
        return handler(...args);
      },
      onNotification: (channel: string, listener: NotificationListener) => {
        const set = notificationListeners.get(channel) ?? new Set<NotificationListener>();
        set.add(listener);
        notificationListeners.set(channel, set);
        return () => {
          set.delete(listener);
        };
      },
    },
  };
  return calls;
}

/** Returns the mounted Bot panel element (works even when closed / aria-hidden). */
export function botPanel(): HTMLElement {
  const panel = document.getElementById("bot-panel");
  assert.ok(panel, "the Bot panel is mounted");
  return panel;
}

installBotTestDom();
installBotTestIpc();
