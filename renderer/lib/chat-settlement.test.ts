import assert from "node:assert/strict";
import { test } from "node:test";
import { applyChatTurnSettlement, chatIncludesSettlementTarget } from "./chat-settlement";
import type { Chat, ChatTurnSettlement } from "./types";

function sampleChat(overrides: Partial<Chat> = {}): Chat {
  return {
    id: "chat-1",
    title: "Test Chat",
    workspaceId: "ws-1",
    providerId: "openai",
    model: "gpt-4.1",
    summaryRevision: "rev-1",
    createdAt: 1_000,
    updatedAt: 1_000,
    messages: [
      {
        id: "user-1",
        role: "user",
        content: "Hello",
        createdAt: 1_000,
      },
    ],
    ...overrides,
  };
}

function sampleSettlement(overrides: Partial<ChatTurnSettlement> = {}): ChatTurnSettlement {
  return {
    chatId: "chat-1",
    message: {
      id: "assistant-1",
      role: "assistant",
      content: "Hi there!",
      createdAt: 2_000,
      model: "gpt-4.1",
    },
    meta: {
      id: "chat-1",
      title: "Test Chat",
      workspaceId: "ws-1",
      providerId: "openai",
      model: "gpt-4.1",
      lastAssistantAt: 2_000,
      lastAssistantSequence: 1,
      lastAssistantMessageId: "assistant-1",
      createdAt: 1_000,
      updatedAt: 2_000,
    },
    summaryRevision: "rev-2",
    previousSummaryRevision: "rev-1",
    messageCount: 2,
    ...overrides,
  };
}

test("applyChatTurnSettlement appends assistant message and updates metadata in O(1)", () => {
  const cached = sampleChat();
  const result = applyChatTurnSettlement(cached, sampleSettlement());
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.chat.messages.length, 2);
  assert.equal(result.chat.messages[0], cached.messages[0]);
  assert.equal(result.chat.messages[1]?.id, "assistant-1");
  assert.equal(result.chat.messages[1]?.content, "Hi there!");
  assert.equal(result.chat.summaryRevision, "rev-2");
  assert.equal(result.chat.updatedAt, 2_000);
  assert.equal(result.chat.lastAssistantMessageId, "assistant-1");
});

test("applyChatTurnSettlement is idempotent when the settled message is already cached", () => {
  const settlement = sampleSettlement();
  const first = applyChatTurnSettlement(sampleChat(), settlement);
  assert.equal(first.ok, true);
  if (!first.ok) return;

  const replay = applyChatTurnSettlement(first.chat, settlement);
  assert.equal(replay.ok, true);
  if (!replay.ok) return;
  assert.equal(replay.chat.messages.length, 2);
  assert.equal(replay.chat.messages[1]?.id, "assistant-1");
});

test("applyChatTurnSettlement rejects missing cache, chat id mismatch, count mismatch, and revision mismatch", () => {
  assert.deepEqual(applyChatTurnSettlement(null, sampleSettlement()), {
    ok: false,
    reason: "missing_cache",
  });

  assert.deepEqual(applyChatTurnSettlement(sampleChat({ id: "other-chat" }), sampleSettlement()), {
    ok: false,
    reason: "chat_id_mismatch",
  });

  assert.deepEqual(applyChatTurnSettlement(sampleChat(), sampleSettlement({ messageCount: 5 })), {
    ok: false,
    reason: "count_mismatch",
  });

  assert.deepEqual(
    applyChatTurnSettlement(
      sampleChat({ summaryRevision: "rev-stale" }),
      sampleSettlement({ previousSummaryRevision: "rev-1" }),
    ),
    {
      ok: false,
      reason: "revision_mismatch",
    },
  );
});

test("applyChatTurnSettlement supports metadata-only settlement when no message was persisted", () => {
  const cached = sampleChat();
  const result = applyChatTurnSettlement(
    cached,
    sampleSettlement({
      message: undefined,
      messageCount: 1,
      meta: {
        ...sampleSettlement().meta,
        title: "Renamed Chat",
        updatedAt: 2_500,
      },
    }),
  );
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.chat.messages.length, 1);
  assert.equal(result.chat.title, "Renamed Chat");
  assert.equal(result.chat.updatedAt, 2_500);
  assert.equal(result.chat.summaryRevision, "rev-2");
});

test("applyChatTurnSettlement fails closed when summaryRevision or previousSummaryRevision is missing", () => {
  // Legacy cached row without summaryRevision must resync instead of trusting messageCount alone.
  assert.deepEqual(
    applyChatTurnSettlement(
      sampleChat({ summaryRevision: undefined }),
      sampleSettlement({ previousSummaryRevision: "rev-1", summaryRevision: "rev-2" }),
    ),
    { ok: false, reason: "revision_mismatch" },
  );

  // Missing settlement.summaryRevision fails closed.
  assert.deepEqual(
    applyChatTurnSettlement(
      sampleChat({ summaryRevision: "rev-1" }),
      sampleSettlement({ previousSummaryRevision: "rev-1", summaryRevision: undefined }),
    ),
    { ok: false, reason: "revision_mismatch" },
  );

  // Missing previousSummaryRevision on append fails closed even when messageCount matches.
  assert.deepEqual(
    applyChatTurnSettlement(
      sampleChat({ summaryRevision: "rev-1" }),
      sampleSettlement({ previousSummaryRevision: undefined, summaryRevision: "rev-2" }),
    ),
    { ok: false, reason: "revision_mismatch" },
  );

  // Unchanged summaryRevision on append fails closed.
  assert.deepEqual(
    applyChatTurnSettlement(
      sampleChat({ summaryRevision: "rev-1" }),
      sampleSettlement({ previousSummaryRevision: "rev-1", summaryRevision: "rev-1" }),
    ),
    { ok: false, reason: "revision_mismatch" },
  );

  // Metadata-only settlement without revisions fails closed.
  assert.deepEqual(
    applyChatTurnSettlement(
      sampleChat({ summaryRevision: undefined }),
      sampleSettlement({
        message: undefined,
        messageCount: 1,
        previousSummaryRevision: undefined,
        summaryRevision: "rev-2",
      }),
    ),
    { ok: false, reason: "revision_mismatch" },
  );
});

test("chatIncludesSettlementTarget recognizes when a refreshed chat catches up to a pending settlement", () => {
  const target = {
    chatId: "chat-1",
    messageId: "assistant-1",
    summaryRevision: "rev-2",
    messageCount: 2,
  };
  assert.equal(chatIncludesSettlementTarget(sampleChat(), target), false);
  assert.equal(
    chatIncludesSettlementTarget(sampleChat({ summaryRevision: "rev-2" }), target),
    true,
  );
  assert.equal(
    chatIncludesSettlementTarget(
      sampleChat({
        messages: [
          ...sampleChat().messages,
          { id: "assistant-1", role: "assistant", content: "Hi!", createdAt: 2_000 },
        ],
      }),
      target,
    ),
    true,
  );
  assert.equal(
    chatIncludesSettlementTarget(
      sampleChat({ id: "other-chat", summaryRevision: "rev-2" }),
      target,
    ),
    false,
  );
});
