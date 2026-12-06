// Minimal IPC bridge primitives. Kept free of runtime parsers so small windows
// (the dictation pill) can talk to main without loading the full `ipc.ts` graph.

import { normalizeIpcError } from "./ipc-error";

type IpcBridge = Window["aidenAPI"]["ipc"];

interface NotificationChannelEntry {
  listeners: Set<{ fn: (payload: unknown) => void }>;
  stop: () => void;
}

// Key multiplexers per bridge object so tests swapping `window.aidenAPI.ipc` remain isolated.
const channelMultiplexers = new WeakMap<IpcBridge, Map<string, NotificationChannelEntry>>();

function bridge(): IpcBridge {
  return window.aidenAPI.ipc;
}

export function invoke<T>(channel: string, ...args: unknown[]): Promise<T> {
  return (bridge().invoke(channel, ...args) as Promise<T>).catch((error: unknown) => {
    throw normalizeIpcError(error);
  });
}

export function onNotification<T>(method: string, handler: (payload: T) => void): () => void {
  const currentBridge = bridge();
  let channels = channelMultiplexers.get(currentBridge);
  if (!channels) {
    channels = new Map();
    channelMultiplexers.set(currentBridge, channels);
  }
  const entry = { fn: handler as (payload: unknown) => void };
  let channelEntry = channels.get(method);
  if (!channelEntry) {
    const listeners = new Set<{ fn: (payload: unknown) => void }>([entry]);
    const stop = currentBridge.onNotification(method, (payload: unknown) => {
      for (const listener of [...listeners]) {
        listener.fn(payload);
      }
    });
    channelEntry = { listeners, stop };
    channels.set(method, channelEntry);
  } else {
    channelEntry.listeners.add(entry);
  }
  let active = true;
  return () => {
    if (!active) return;
    active = false;
    channelEntry.listeners.delete(entry);
    if (channelEntry.listeners.size === 0) {
      channels.delete(method);
      channelEntry.stop();
    }
  };
}
