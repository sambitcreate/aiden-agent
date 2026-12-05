/* global localStorage, window */
// The `window.aidenAPI` stub installed with `page.addInitScript` before any renderer code runs.
// `ipc.invoke(channel, ...args)` answers from the story's fixture
// (`rust/parity/fixtures/<shard>/stories/<story>.json`, `{ "channels": { "<channel>": value } }`);
// unknown channels resolve to `null`. Notifications and native theme are inert fakes. The stub
// never reaches the network or the file system.

import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

import { repoRoot } from "./contract.mjs";

/** The story's fixture, or an empty one. */
export function readFixture(shard, story) {
  const file = path.join(repoRoot, "rust/parity/fixtures", shard, "stories", `${story}.json`);
  return existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : { channels: {} };
}

/** The init script body: runs in the page, so it only uses its own argument. */
export function installApiStub({ fixture, storageKey, appearance }) {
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
