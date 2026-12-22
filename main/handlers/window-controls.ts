// IPC for the window controls Aiden draws in its own top bar on Linux.
// Only the main window's own document may move, resize or close it.

import type { WindowControlsState } from "../../renderer/shared/window-chrome.js";
import { singleArg } from "../trusted-ipc-core.js";
import { defineIpcGroup, type GroupHandlers } from "./define-ipc-group.js";

export const WINDOW_GET_STATE_CHANNEL = "app:window:getState";
export const WINDOW_MINIMIZE_CHANNEL = "app:window:minimize";
export const WINDOW_TOGGLE_MAXIMIZE_CHANNEL = "app:window:toggleMaximize";
export const WINDOW_CLOSE_CHANNEL = "app:window:close";
export const WINDOW_SHOW_MENU_CHANNEL = "app:window:showMenu";
export const WINDOW_STATE_NOTIFICATION_CHANNEL = "app:window-state";

export type WindowControlEndpoints = {
  [WINDOW_GET_STATE_CHANNEL]: {
    readonly args: readonly [];
    readonly result: WindowControlsState | null;
  };
  [WINDOW_MINIMIZE_CHANNEL]: { readonly args: readonly []; readonly result: boolean };
  [WINDOW_TOGGLE_MAXIMIZE_CHANNEL]: {
    readonly args: readonly [];
    readonly result: WindowControlsState | null;
  };
  [WINDOW_CLOSE_CHANNEL]: { readonly args: readonly []; readonly result: boolean };
  [WINDOW_SHOW_MENU_CHANNEL]: {
    readonly args: readonly [point: { x: number; y: number } | null];
    readonly result: boolean;
  };
};

export const WINDOW_CONTROL_IPC_GROUP = defineIpcGroup<WindowControlEndpoints, "window-controls">(
  "window-controls",
  {
    [WINDOW_GET_STATE_CHANNEL]: "main-window",
    [WINDOW_MINIMIZE_CHANNEL]: "main-window",
    [WINDOW_TOGGLE_MAXIMIZE_CHANNEL]: "main-window",
    [WINDOW_CLOSE_CHANNEL]: "main-window",
    [WINDOW_SHOW_MENU_CHANNEL]: "main-window",
  },
);

/** The slice of `BrowserWindow` these handlers use. */
export interface ControlledWindow {
  readonly webContents: { readonly id: number };
  isDestroyed(): boolean;
  isMaximized(): boolean;
  isFullScreen(): boolean;
  minimize(): void;
  maximize(): void;
  unmaximize(): void;
  close(): void;
}

type Handle = (
  channel: string,
  handler: (event: { sender: { id: number } }, ...args: unknown[]) => unknown,
) => void;

export interface WindowControlHandlerDeps<W extends ControlledWindow> {
  handle: Handle;
  /** The main window, or null while none is open. */
  mainWindow: () => W | null;
  /**
   * Pops the application menu at a point in the window's content, in CSS
   * pixels. Returns false when there is no menu to show.
   */
  popupMenu: (window: W, point: { x: number; y: number }) => boolean;
}

export function windowControlsState(window: ControlledWindow): WindowControlsState {
  return { maximized: window.isMaximized(), fullScreen: window.isFullScreen() };
}

function parseMenuPoint(value: unknown): { x: number; y: number } | null {
  if (typeof value !== "object" || value === null) return null;
  const { x, y } = value as Record<string, unknown>;
  if (typeof x !== "number" || typeof y !== "number" || !Number.isFinite(x) || !Number.isFinite(y))
    return null;
  if (x < 0 || y < 0 || x > 100_000 || y > 100_000) return null;
  return { x: Math.round(x), y: Math.round(y) };
}

export function createWindowControlHandlers<
  W extends ControlledWindow,
  TEvent extends { sender: { id: number } } = { sender: { id: number } },
>(
  deps: Omit<WindowControlHandlerDeps<W>, "handle">,
): GroupHandlers<WindowControlEndpoints, TEvent> {
  const owned = (event: TEvent): W | null => {
    const window = deps.mainWindow();
    if (!window || window.isDestroyed() || event.sender.id !== window.webContents.id) return null;
    return window;
  };

  return {
    [WINDOW_GET_STATE_CHANNEL]: {
      handle: (event) => {
        const window = owned(event);
        return window ? windowControlsState(window) : null;
      },
    },
    [WINDOW_MINIMIZE_CHANNEL]: {
      handle: (event) => {
        const window = owned(event);
        if (!window) return false;
        window.minimize();
        return true;
      },
    },
    [WINDOW_TOGGLE_MAXIMIZE_CHANNEL]: {
      handle: (event) => {
        const window = owned(event);
        if (!window || window.isFullScreen()) return null;
        if (window.isMaximized()) window.unmaximize();
        else window.maximize();
        return windowControlsState(window);
      },
    },
    [WINDOW_CLOSE_CHANNEL]: {
      handle: (event) => {
        const window = owned(event);
        if (!window) return false;
        // Goes through the window's guarded `close` handler, like the title bar's X.
        window.close();
        return true;
      },
    },
    [WINDOW_SHOW_MENU_CHANNEL]: {
      decode: singleArg(parseMenuPoint),
      handle: (event, parsed) => {
        const window = owned(event);
        if (!window || !parsed) return false;
        return deps.popupMenu(window, parsed);
      },
    },
  };
}

export function registerWindowControlHandlers<W extends ControlledWindow>(
  deps: WindowControlHandlerDeps<W>,
): void {
  const handlers = createWindowControlHandlers<W>(deps);
  for (const channel of WINDOW_CONTROL_IPC_GROUP.channels) {
    const spec = handlers[channel] as {
      readonly decode?: (...raw: unknown[]) => readonly unknown[];
      readonly handle: (event: { sender: { id: number } }, ...args: unknown[]) => unknown;
    };
    deps.handle(channel, (event, ...rawArgs) => {
      const decoded = spec.decode ? spec.decode(...rawArgs) : [];
      return spec.handle(event, ...decoded);
    });
  }
}

/**
 * Sends the window's maximize and full-screen state to its document whenever
 * either changes. Returns a function that stops listening.
 */
export function trackWindowControlsState(
  window: ControlledWindow & {
    on(event: string, listener: () => void): unknown;
    removeListener(event: string, listener: () => void): unknown;
  },
  send: (state: WindowControlsState) => void,
): () => void {
  let last: WindowControlsState | null = null;
  const publish = () => {
    if (window.isDestroyed()) return;
    const next = windowControlsState(window);
    if (last && last.maximized === next.maximized && last.fullScreen === next.fullScreen) return;
    last = next;
    send(next);
  };
  const events = [
    "maximize",
    "unmaximize",
    "enter-full-screen",
    "leave-full-screen",
    "restore",
    "resize",
  ];
  for (const name of events) window.on(name, publish);
  return () => {
    for (const name of events) window.removeListener(name, publish);
  };
}
