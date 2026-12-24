/* global localStorage, structuredClone, window, console */
// The `window.aidenAPI` stub installed with `page.addInitScript` before any renderer code runs.
// It has the preload bridge's real shape (`renderer/preload.ts`): `window.chrome`,
// `ipc.invoke` / `ipc.onNotification`, `attachments`, `nativeTheme`, `systemPreferences` and
// `accessibility`, every native method routed through the same channel table as `ipc.invoke`.
//
// Answers come from the story's fixture
// (`rust/parity/fixtures/<shard>/stories/<story>.json`, `{ "channels": { "<channel>": value } }`)
// over the inert app defaults in `ipc-defaults.mjs`. A channel value may also be
//   { "$byArg": { "<String(first argument)>": value, ... }, "$default"?: value }
//   { "$reject": "message" }
// An unhandled channel is logged, recorded in `window.__aidenStub.unhandled` (the capture fails
// on it) and rejects: it never resolves `undefined` silently. Notifications listed in the
// fixture's `notifications` (`[{ channel, payload }]`) are delivered after the story mounts;
// `window.__aidenStub.emit(channel, payload)` delivers one on demand. The stub never reaches the
// network or the file system.

import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

import { repoRoot } from "./contract.mjs";
import { DESKTOP_APP_INFO, IPC_DEFAULTS } from "./ipc-defaults.mjs";

/** The story's fixture. Every non-design story has one; the design sink may go without. */
export function readFixture(shard, story, { required = false } = {}) {
  const file = path.join(repoRoot, "rust/parity/fixtures", shard, "stories", `${story}.json`);
  if (!existsSync(file)) {
    if (required) throw new Error(`no fixture ${path.relative(repoRoot, file)}`);
    return { channels: {} };
  }
  return JSON.parse(readFileSync(file, "utf8"));
}

/** The init-script argument for one story and variant. `desktopHost`: answer as the real macOS app. */
export function stubOptions({ fixture, storageKey, appearance, strict = true, desktopHost = false }) {
  const defaults = desktopHost ? { ...IPC_DEFAULTS, "app:getInfo": DESKTOP_APP_INFO } : IPC_DEFAULTS;
  return { fixture, defaults, storageKey, appearance, strict };
}

/** The init script body: runs in the page, so it only uses its own argument. */
export function installApiStub({ fixture, defaults, storageKey, appearance, strict }) {
  try {
    localStorage.setItem(storageKey, JSON.stringify(appearance));
    for (const [key, value] of Object.entries((fixture && fixture.localStorage) || {})) {
      localStorage.setItem(key, typeof value === "string" ? value : JSON.stringify(value));
    }
  } catch {
    // Storage unavailable: the tool's mount assertion reports it.
  }
  const own = (fixture && fixture.channels) || {};
  const base = defaults || {};
  const has = (table, channel) => Object.prototype.hasOwnProperty.call(table, channel);
  const state = { unhandled: [], invoked: [], listeners: new Map(), lastStreamId: null };
  const dark = appearance.mode === "dark";
  // The computer's own look matches the variant (the references are of a Mac in that mode).
  const derived = {
    "aiden:theme:get": { themeSource: "system", shouldUseDarkColors: dark, shouldUseHighContrastColors: false },
    "aiden:theme:set": true,
    // The persisted appearance is the variant the capture asks for; `useTheme` re-reads it on
    // mount and would otherwise repaint a dark story light.
    "settings:getAppearance": appearance,
  };
  const clone = (value) => (value === undefined || value === null ? value : structuredClone(value));
  const resolve = (value, args) => {
    if (value && typeof value === "object" && !Array.isArray(value)) {
      if (has(value, "$pending")) return new Promise(() => {});
      if (has(value, "$reject")) return Promise.reject(new Error(String(value.$reject)));
      if (has(value, "$byArg")) {
        const key = typeof args[0] === "string" ? args[0] : JSON.stringify(args[0]);
        if (has(value.$byArg, key)) return Promise.resolve(clone(value.$byArg[key]));
        if (has(value, "$default")) return Promise.resolve(clone(value.$default));
        return null;
      }
    }
    return Promise.resolve(clone(value));
  };
  const invoke = (channel, ...args) => {
    state.invoked.push(channel);
    if (channel === "chat:start" && typeof args[0] === "string") state.lastStreamId = args[0];
    for (const table of [own, derived, base]) {
      if (!has(table, channel)) continue;
      const answer = resolve(table[channel], args);
      if (answer) {
        return answer.then((v) =>
          v && typeof v === "object" && !Array.isArray(v) && v.streamId === "$lastStreamId" && state.lastStreamId
            ? { ...v, streamId: state.lastStreamId }
            : v,
        );
      }
    }
    // A caller that passes no defaults (an older tool) gets the old answer for anything else.
    if (defaults === undefined) return Promise.resolve(null);
    const detail = `${channel}(${args.map((a) => JSON.stringify(a)).join(", ").slice(0, 200)})`;
    state.unhandled.push(detail);
    if (strict) console.error(`[aiden-stub] unhandled IPC channel ${detail}`);
    return Promise.reject(new Error(`reference-shots stub: unhandled IPC channel ${channel}`));
  };
  const subscribe = (channel, callback) => {
    let set = state.listeners.get(channel);
    if (!set) {
      set = new Set();
      state.listeners.set(channel, set);
    }
    set.add(callback);
    return () => set.delete(callback);
  };
  state.emit = (channel, payload) => {
    const resolved =
      payload && typeof payload === "object" && !Array.isArray(payload) && payload.streamId === "$lastStreamId" && state.lastStreamId
        ? { ...payload, streamId: state.lastStreamId }
        : payload;
    for (const callback of state.listeners.get(channel) ?? []) callback(clone(resolved));
  };
  state.emitFixtureNotifications = () => {
    for (const { channel, payload } of (fixture && fixture.notifications) || []) state.emit(channel, payload);
  };
  window.__aidenStub = state;
  window.aidenAPI = {
    window: { chrome: (fixture && fixture.windowChrome) || "mac" },
    ipc: { invoke, onNotification: subscribe },
    attachments: {
      readDroppedFiles: () => invoke("aiden:attachments:dropped-read"),
      readClipboardImages: () => invoke("aiden:attachments:clipboard-read"),
    },
    nativeTheme: {
      getInfo: () => invoke("aiden:theme:get"),
      setThemeSource: (source) => invoke("aiden:theme:set", source),
      onChanged: (callback) => subscribe("aiden:theme:changed", callback),
    },
    systemPreferences: {
      getMediaAccessStatus: (mediaType) => invoke("aiden:media:status", mediaType),
      askForMediaAccess: (mediaType) => invoke("aiden:media:request", mediaType),
    },
    accessibility: {
      isTrusted: () => invoke("aiden:accessibility:status"),
      request: () => invoke("aiden:accessibility:request"),
      openSettings: () => invoke("aiden:accessibility:open-settings"),
    },
  };
}

/**
 * The design shard's stub, unchanged since its references were captured: the component sink
 * reads no fixture data, unknown channels resolve to `null`, and notifications and native theme
 * are inert. Kept apart so the design references stay byte-identical.
 */
export function installSinkStub({ fixture, storageKey, appearance }) {
  try {
    localStorage.setItem(storageKey, JSON.stringify(appearance));
  } catch {
    // Storage unavailable: the tool's mount assertion reports it.
  }
  const channels = (fixture && fixture.channels) || {};
  const listeners = new Set();
  const answer = (channel) => (Object.prototype.hasOwnProperty.call(channels, channel) ? channels[channel] : null);
  window.aidenAPI = {
    ipc: {
      invoke: (channel) => Promise.resolve(answer(channel)),
      send: () => undefined,
    },
    onNotification: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    nativeTheme: {
      shouldUseDarkColors: appearance.mode === "dark",
      onUpdated: () => () => undefined,
    },
  };
}
