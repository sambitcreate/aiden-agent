import assert from "node:assert/strict";
import { test } from "node:test";
import {
  chatMetaForRenderer,
  chatTurnSettlementForRenderer,
  messageForRenderer,
} from "./visible-chat-projection.js";
import type { Chat, ChatMessage } from "./types.js";

const VALID_SHA256 = "a".repeat(64);

test("messageForRenderer strips private pi protocol and projects stored image URLs", () => {
  const message: ChatMessage = {
    id: "assistant-1",
    role: "assistant",
    content: "Rendered image",
    createdAt: 2_000,
    model: "gpt-4.1",
    pi: {
      role: "assistant",
      content: [{ type: "text", text: "secret raw pi" }],
      api: "openai-responses",
      provider: "openai",
      model: "gpt-4.1",
      usage: {
        input: 10,
        output: 20,
        cacheRead: 0,
        cacheWrite: 0,
        totalTokens: 30,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
      },
      stopReason: "stop",
      timestamp: 2_000,
    },
    attachments: [
      {
        id: "img-1",
        name: "chart.png",
        mimeType: "image/png",
        kind: "image",
        size: 128,
        sha256: VALID_SHA256,
        data: "AAAA",
      },
    ],
  };

  const projected = messageForRenderer("chat-123", message);
  assert.equal("pi" in projected, false);
  assert.equal(projected.id, "assistant-1");
  assert.equal(projected.content, "Rendered image");
  assert.equal(projected.attachments?.length, 1);
  assert.equal(projected.attachments?.[0]?.data, undefined);
  assert.equal(projected.attachments?.[0]?.sha256, VALID_SHA256);
  assert.match(projected.attachments?.[0]?.url ?? "", /^aiden-attachment:/u);
});

test("chatTurnSettlementForRenderer produces constant-size delta without full message history", () => {
  const persistedAssistant: ChatMessage = {
    id: "assistant-2",
    role: "assistant",
    content: "Latest answer",
    createdAt: 3_000,
    model: "gpt-4.1",
  };
  const chat: Chat = {
    id: "chat-delta",
    title: "Long conversation",
    workspaceId: "ws-1",
    providerId: "openai",
    model: "gpt-4.1",
    createdAt: 1_000,
    updatedAt: 3_000,
    messages: [
      { id: "user-1", role: "user", content: "First", createdAt: 1_000 },
      { id: "assistant-1", role: "assistant", content: "First reply", createdAt: 1_500 },
      { id: "user-2", role: "user", content: "Second", createdAt: 2_000 },
      persistedAssistant,
    ],
  };

  const meta = chatMetaForRenderer(chat);
  assert.equal("summaryRevision" in meta, false);
  assert.equal(meta.lastAssistantMessageId, "assistant-2");
  assert.equal(meta.lastAssistantSequence, 3);
  assert.equal(meta.lastAssistantAt, 3_000);

  const settlement = chatTurnSettlementForRenderer(chat, persistedAssistant, "prev-rev");
  assert.ok(settlement);
  assert.equal(settlement.chatId, "chat-delta");
  assert.equal(settlement.message?.id, "assistant-2");
  assert.equal(settlement.messageCount, 4);
  assert.equal(settlement.previousSummaryRevision, "prev-rev");
  assert.ok(
    typeof settlement.summaryRevision === "string" && settlement.summaryRevision.length > 0,
  );
  assert.equal("messages" in settlement, false);
});
