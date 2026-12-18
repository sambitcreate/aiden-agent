import assert from "node:assert/strict";
import { test } from "node:test";
import type { Chat, ChatMessage } from "./types.js";
import {
  LOCAL_CHAT_WINDOW_DEFAULT_LIMIT,
  LOCAL_CHAT_WINDOW_MAX_JSON_BYTES,
  chatWindowForRenderer,
  searchChatMessages,
} from "./visible-chat-projection.js";
import {
  readChatForRenderer,
  readChatWindowForRenderer,
  searchChatForRenderer,
  type ChatReadDependencies,
} from "./chat-read.js";

function makeChat(messageCount: number, contentFactory?: (index: number) => string): Chat {
  const messages: ChatMessage[] = Array.from({ length: messageCount }, (_, index) => ({
    id: `msg-${index}`,
    role: index % 2 === 0 ? "user" : "assistant",
    content: contentFactory ? contentFactory(index) : `Message body ${index}`,
    createdAt: 1_700_000_000_000 + index * 1000,
  }));
  return {
    id: "chat-window-test",
    workspaceId: "ws-1",
    title: "Long conversation",
    messages,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_000 + messageCount * 1000,
  };
}

function makeDeps(chat: Chat | null): ChatReadDependencies {
  return {
    chatStore: {
      get: async (id) => (chat && chat.id === id ? chat : null),
      getWithImageReferences: async (id) => (chat && chat.id === id ? chat : null),
    },
    llmClient: {
      isChatOwnedByInactiveRenderer: () => false,
      isChatBusy: () => false,
      waitForChatIdle: async () => true,
      drainPostTurnSettlement: async () => {},
    },
    displayImageArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => false,
    },
    generativeUiArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => false,
    },
  };
}

test("chatWindowForRenderer returns bounded newest window and paginates backwards with before cursor", () => {
  const chat = makeChat(500);

  const page1 = chatWindowForRenderer(chat);
  assert.ok(page1.chat);
  assert.equal(page1.chat.messages.length, LOCAL_CHAT_WINDOW_DEFAULT_LIMIT);
  assert.equal(page1.chat.messages[0]?.id, "msg-440");
  assert.equal(page1.chat.messages[page1.chat.messages.length - 1]?.id, "msg-499");
  assert.equal(page1.hasOlder, true);
  assert.equal(page1.oldestMessageId, "msg-440");
  assert.equal(page1.totalMessageCount, 500);
  assert.equal(page1.cursorFound, true);

  const page2 = chatWindowForRenderer(chat, {
    before: page1.oldestMessageId!,
    limit: 100,
  });
  assert.ok(page2.chat);
  assert.equal(page2.chat.messages.length, 100);
  assert.equal(page2.chat.messages[0]?.id, "msg-340");
  assert.equal(page2.chat.messages[page2.chat.messages.length - 1]?.id, "msg-439");
  assert.equal(page2.hasOlder, true);
  assert.equal(page2.oldestMessageId, "msg-340");
  assert.equal(page2.cursorFound, true);

  // Requesting more than remains at the start reaches the oldest message with hasOlder: false.
  const firstPage = chatWindowForRenderer(chat, {
    before: "msg-25",
    limit: 60,
  });
  assert.ok(firstPage.chat);
  assert.equal(firstPage.chat.messages.length, 25);
  assert.equal(firstPage.chat.messages[0]?.id, "msg-0");
  assert.equal(firstPage.chat.messages[firstPage.chat.messages.length - 1]?.id, "msg-24");
  assert.equal(firstPage.hasOlder, false);
  assert.equal(firstPage.oldestMessageId, "msg-0");
});

test("chatWindowForRenderer enforces 1 MiB JSON budget by dropping oldest messages in the window", () => {
  const bigChunk = "x".repeat(300_000);
  const chat = makeChat(10, (index) => `msg-${index}-${bigChunk}`);

  const projected = chatWindowForRenderer(chat, { limit: 10 });
  assert.ok(projected.chat);
  const encodedBytes = Buffer.byteLength(JSON.stringify(projected.chat), "utf8");
  assert.ok(
    encodedBytes <= LOCAL_CHAT_WINDOW_MAX_JSON_BYTES,
    `expected <= 1 MiB, got ${encodedBytes} bytes`,
  );
  assert.ok(projected.chat.messages.length < 10, "oldest messages dropped to fit 1 MiB budget");
  assert.equal(
    projected.chat.messages[projected.chat.messages.length - 1]?.id,
    "msg-9",
    "newest message is preserved",
  );
  assert.equal(
    projected.hasOlder,
    true,
    "hasOlder stays true when messages were dropped for budget",
  );
  assert.equal(projected.oldestMessageId, projected.chat.messages[0]?.id ?? null);
});

test("chatWindowForRenderer handles missing before cursor safely without throwing", () => {
  const chat = makeChat(20);
  const missing = chatWindowForRenderer(chat, {
    before: "does-not-exist",
    limit: 10,
  });
  assert.ok(missing.chat);
  assert.equal(missing.cursorFound, false);
  assert.equal(missing.chat.messages.length, 0);
  assert.equal(missing.hasOlder, false);
  assert.equal(missing.oldestMessageId, null);
  assert.equal(missing.totalMessageCount, 20);
});

test("readChatForRenderer stays backward compatible while readChatWindowForRenderer slices", async () => {
  const chat = makeChat(120);
  const deps = makeDeps(chat);

  const full = await readChatForRenderer(deps, chat.id);
  assert.ok(full.chat);
  assert.equal(full.chat.messages.length, 120, "chats:get continues returning full transcript");

  const windowed = await readChatWindowForRenderer(deps, chat.id, {
    limit: 30,
  });
  assert.ok(windowed.chat);
  assert.equal(windowed.chat.messages.length, 30);
  assert.equal(windowed.hasOlder, true);
  assert.equal(windowed.oldestMessageId, "msg-90");
  assert.equal(windowed.totalMessageCount, 120);
});

test("searchChatMessages and searchChatForRenderer match across full history with case-insensitive Unicode folding", async () => {
  const chat = makeChat(5, (index) => {
    if (index === 0) return "Early release notes and RELEASE plan";
    if (index === 2) return "Turkish İ and Greek ΟΣ markers";
    if (index === 4) return "Final release summary";
    return `Filler ${index}`;
  });

  const result = await searchChatForRenderer(makeDeps(chat), chat.id, "release");
  assert.equal(result.truncated, false);
  assert.equal(result.totalMatches, 3);
  assert.deepEqual(result.matches, [
    { messageId: "msg-0", count: 2 },
    { messageId: "msg-4", count: 1 },
  ]);

  const greek = searchChatMessages(chat, "ος");
  assert.deepEqual(greek.matches, [{ messageId: "msg-2", count: 1 }]);

  const limited = searchChatMessages(chat, "release", 2);
  assert.equal(limited.totalMatches, 2);
  assert.equal(limited.truncated, true);
  assert.deepEqual(limited.matches, [{ messageId: "msg-0", count: 2 }]);
});
