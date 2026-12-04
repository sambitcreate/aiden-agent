import assert from "node:assert/strict";
import test from "node:test";

import { createDesignModeExit } from "./design-mode-exit.js";

test("exit turns design mode off, revokes the chat's grants, clears its style watches and broadcasts the change, for that chat only", async () => {
  const steps: string[] = [];
  const designMode = new Map([
    ["chat-1", true],
    ["chat-2", true],
  ]);
  const exit = createDesignModeExit({
    chatStore: {
      setDesignMode: async (chatId, enabled) => {
        await new Promise((resolve) => setImmediate(resolve));
        designMode.set(chatId, enabled);
        steps.push(`store ${chatId}`);
      },
    },
    designGrants: { revokeChat: (chatId) => steps.push(`grants ${chatId}`) },
    stylesWatch: { clearChat: (chatId) => steps.push(`watches ${chatId}`) },
    broadcast: (event) => steps.push(`broadcast ${event.chatId} ${event.designMode}`),
  });
  await exit("chat-1");
  assert.deepEqual(steps, [
    "store chat-1",
    "grants chat-1",
    "watches chat-1",
    "broadcast chat-1 false",
  ]);
  assert.deepEqual(
    [...designMode],
    [
      ["chat-1", false],
      ["chat-2", true],
    ],
  );
});

test("a store that refuses leaves the grants, the watches and the windows as they were", async () => {
  const steps: string[] = [];
  const exit = createDesignModeExit({
    chatStore: {
      setDesignMode: async () => {
        throw new Error("chat is gone");
      },
    },
    designGrants: { revokeChat: (chatId) => steps.push(`grants ${chatId}`) },
    stylesWatch: { clearChat: (chatId) => steps.push(`watches ${chatId}`) },
    broadcast: (event) => steps.push(`broadcast ${event.chatId}`),
  });
  await assert.rejects(exit("chat-1"), /chat is gone/u);
  assert.deepEqual(steps, []);
});
