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
  const fixture = JSON.parse(readFileSync(file, "utf8"));
  if (!fixture.extends) return fixture;
  // A story that differs from another only in a few answers names it in `extends`.
  const base = readFixture(shard, fixture.extends, { required: true });
  return {
    ...base,
    ...fixture,
    localStorage: { ...base.localStorage, ...fixture.localStorage },
    channels: { ...base.channels, ...fixture.channels },
  };
}

/** The init-script argument for one story and variant. `desktopHost`: answer as the real macOS app. */
export function stubOptions({ fixture, storageKey, appearance, strict = true, desktopHost = false }) {
  if (!desktopHost) return { fixture, defaults: IPC_DEFAULTS, storageKey, appearance, strict };
  const defaults = { ...IPC_DEFAULTS, "app:getInfo": DESKTOP_APP_INFO };
  // The app's settings hold the same onboarding record that `app:getOnboardingState` answers
  // (chat-pane.tsx:4761 reads its outcome from there).
  const settings = {
    onboarding: IPC_DEFAULTS["app:getOnboardingState"],
    ...(fixture.channels?.["settings:get"] ?? IPC_DEFAULTS["settings:get"]),
  };
  // Main answers a save with the whole settings, which replace the ones the page read.
  const channels = { "settings:set": settings, ...fixture.channels, "settings:get": settings };
  return { fixture: { ...fixture, channels }, defaults, storageKey, appearance, strict };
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
    "settings:getAppearanceState": { appearance, pending: false },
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
  /** Main's combined reads, put together from the single reads a story answers. */
  const composed = {
    // `chats:getWindow` (main/handlers/chats-read.ts): the whole stubbed chat is one window.
    "chats:getWindow": async (id) => {
      const read = (await invoke("chats:get", id)) ?? {
        chat: null,
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      };
      const totalMessageCount = read.chat?.messages?.length ?? 0;
      return { ...read, hasOlder: false, hasNewer: false, totalMessageCount, windowStartIndex: 0, revision: "reference" };
    },
    // `app:bootstrap` (main/handlers/app-bootstrap-core.ts).
    "app:bootstrap": async (request) => {
      const [info, settings, providers, workspaces, regularChats, onboarding, activitySnapshot] = await Promise.all(
        ["app:getInfo", "settings:get", "providers:list", "workspaces:list", "chats:list", "app:getOnboardingState", "chats:activitySnapshot"].map(
          (channel) => invoke(channel),
        ),
      );
      const onboardingNeeded = onboarding.outcome === "incomplete";
      const known = (id) => (workspaces.some((workspace) => workspace.id === id) ? id : undefined);
      const initialWorkspaceId = known(request?.preferredWorkspaceId) ?? known(settings.lastWorkspaceId) ?? workspaces[0]?.id;
      const latest = onboardingNeeded ? undefined : regularChats.find((chat) => chat.workspaceId === initialWorkspaceId);
      const initialChat = latest ? await invoke("chats:get", latest.id) : null;
      const nativeTheme = derived["aiden:theme:get"];
      return { info, settings, appearance, nativeTheme, onboardingNeeded, initialWorkspaceId, providers, workspaces, regularChats, initialChat, activitySnapshot };
    },
  };
  const invoke = (channel, ...args) => {
    state.invoked.push(channel);
    if (!has(own, channel) && has(composed, channel)) return composed[channel](...args);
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
