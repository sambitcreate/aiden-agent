import assert from "node:assert/strict";
import test from "node:test";
import { registerDictationHistoryHandlers } from "./dictation-history.js";

type Event = { mainWindow: boolean };

function registered() {
  const handlers = new Map<string, (event: Event, ...args: unknown[]) => unknown>();
  const calls: unknown[][] = [];
  registerDictationHistoryHandlers<Event>({
    handle: (channel, handler) => handlers.set(channel, handler),
    requireMainWindow: (event) => {
      if (!event.mainWindow) throw new Error("Dictation history needs the active window.");
    },
    store: () => ({
      list: async () => [],
      readAudio: async (id) => {
        calls.push(["readAudio", id]);
        return { bytes: Uint8Array.from([1]), mimeType: "audio/wav" as const };
      },
      setStarred: async (id, starred) => {
        calls.push(["star", id, starred]);
        return true;
      },
      delete: async (id) => {
        calls.push(["delete", id]);
        return true;
      },
      clear: async () => {
        calls.push(["clear"]);
      },
    }),
    retry: async (id, decoded) => {
      calls.push(["retry", id, decoded]);
      return "copied text";
    },
  });
  const invoke = (channel: string, event: Event, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    assert.ok(handler, `${channel} is registered`);
    return Promise.resolve().then(() => handler(event, ...args));
  };
  return { handlers, calls, invoke };
}

const MAIN = { mainWindow: true };

test("every History channel refuses a sender that is not the main window", async () => {
  const { handlers, invoke, calls } = registered();
  assert.deepEqual([...handlers.keys()].sort(), [
    "dictation:historyAudio",
    "dictation:historyClear",
    "dictation:historyDelete",
    "dictation:historyList",
    "dictation:historyRetry",
    "dictation:historyStar",
  ]);
  for (const channel of handlers.keys()) {
    await assert.rejects(invoke(channel, { mainWindow: false }, "abc", true), /active window/u);
  }
  assert.deepEqual(calls, []);
});

test("History calls validate ids and arguments before reaching the store", async () => {
  const { invoke, calls } = registered();
  await assert.rejects(
    invoke("dictation:historyDelete", MAIN, "../index"),
    /Invalid dictation history id/u,
  );
  await assert.rejects(invoke("dictation:historyAudio", MAIN, 42), /Invalid dictation history id/u);
  await assert.rejects(invoke("dictation:historyStar", MAIN, "abc", "yes"), /Invalid star/u);
  assert.deepEqual(calls, []);

  assert.equal(await invoke("dictation:historyStar", MAIN, "abc", true), true);
  assert.deepEqual(await invoke("dictation:historyAudio", MAIN, "abc"), {
    bytes: Uint8Array.from([1]),
    mimeType: "audio/wav",
  });
  assert.equal(await invoke("dictation:historyRetry", MAIN, "abc"), "copied text");
  await invoke("dictation:historyDelete", MAIN, "abc");
  await invoke("dictation:historyClear", MAIN);
  assert.deepEqual(calls, [
    ["star", "abc", true],
    ["readAudio", "abc"],
    ["retry", "abc", undefined],
    ["delete", "abc"],
    ["clear"],
  ]);
});
