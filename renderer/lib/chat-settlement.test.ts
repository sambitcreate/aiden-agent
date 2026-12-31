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
  // Windowed chat whose loaded slice is shorter than messageCount still matches via totalMessageCount.
  assert.equal(
    chatIncludesSettlementTarget(
      sampleChat({ totalMessageCount: 100, messages: sampleChat().messages }),
      { chatId: "chat-1", messageCount: 100 },
    ),
    true,
  );
});

test("applyChatTurnSettlement merges into windowed chats, enforces sliding eviction cap, and preserves open history views", () => {
  // Active newest-edge windowed chat: 50 loaded messages out of 200 total.
  const windowed50 = sampleChat({
    messages: Array.from({ length: 50 }, (_, i) => ({
      id: `m-${150 + i}`,
      role: i % 2 === 0 ? ("user" as const) : ("assistant" as const),
      content: `Msg ${150 + i}`,
      createdAt: 1_000 + i,
    })),
    windowHasOlder: true,
    windowHasNewer: false,
    totalMessageCount: 200,
    windowStartIndex: 150,
    windowRevision: "1049:200",
    summaryRevision: "rev-200",
  });
  const settlement201 = sampleSettlement({
    message: {
      id: "m-200",
      role: "assistant",
      content: "Turn 201",
      createdAt: 2_000,
    },
    meta: {
      ...sampleSettlement().meta,
      lastAssistantAt: 2_000,
      lastAssistantSequence: 200,
      lastAssistantMessageId: "m-200",
      updatedAt: 2_000,
    },
    summaryRevision: "rev-201",
    previousSummaryRevision: "rev-200",
    messageCount: 201,
  });

  const appended = applyChatTurnSettlement(windowed50, settlement201);
  assert.equal(appended.ok, true);
  if (!appended.ok) return;
  assert.equal(appended.chat.messages.length, 51);
  assert.equal(appended.chat.messages[50]?.id, "m-200");
  assert.equal(appended.chat.totalMessageCount, 201);
  assert.equal(appended.chat.windowStartIndex, 150);
  assert.equal(appended.chat.windowHasOlder, true);
  assert.equal(appended.chat.windowHasNewer, false);
  assert.equal(appended.chat.windowRevision, "2000:201");

  // Idempotent replay on a windowed chat succeeds without duplicating the message.
  const replayed = applyChatTurnSettlement(appended.chat, settlement201);
  assert.equal(replayed.ok, true);
  if (!replayed.ok) return;
  assert.equal(replayed.chat.messages.length, 51);
  assert.equal(replayed.chat.totalMessageCount, 201);

  // Evicts from the oldest edge when appending past maxMessages.
  const capped = applyChatTurnSettlement(windowed50, settlement201, { maxMessages: 50 });
  assert.equal(capped.ok, true);
  if (!capped.ok) return;
  assert.equal(capped.chat.messages.length, 50);
  assert.equal(capped.chat.messages[0]?.id, "m-151");
  assert.equal(capped.chat.messages[49]?.id, "m-200");
  assert.equal(capped.chat.windowStartIndex, 151);
  assert.equal(capped.chat.windowHasOlder, true);
  assert.equal(capped.chat.windowHasNewer, false);

  // Open history window (`windowHasNewer: true`): advance metadata/totals without mutating messages.
  const historyWindow = sampleChat({
    messages: Array.from({ length: 50 }, (_, i) => ({
      id: `m-${i}`,
      role: i % 2 === 0 ? ("user" as const) : ("assistant" as const),
      content: `History ${i}`,
      createdAt: 100 + i,
    })),
    windowHasOlder: false,
    windowHasNewer: true,
    totalMessageCount: 200,
    windowStartIndex: 0,
    windowRevision: "1049:200",
    summaryRevision: "rev-200",
  });
  const historySettled = applyChatTurnSettlement(historyWindow, settlement201);
  assert.equal(historySettled.ok, true);
  if (!historySettled.ok) return;
  assert.equal(historySettled.chat.messages, historyWindow.messages);
  assert.equal(historySettled.chat.windowHasOlder, false);
  assert.equal(historySettled.chat.windowHasNewer, true);
  assert.equal(historySettled.chat.windowStartIndex, 0);
  assert.equal(historySettled.chat.totalMessageCount, 201);
  assert.equal(historySettled.chat.summaryRevision, "rev-201");
  assert.equal(historySettled.chat.windowRevision, "2000:201");

  // Idempotent replay on history window also succeeds cleanly.
  const historyReplayed = applyChatTurnSettlement(historySettled.chat, settlement201);
  assert.equal(historyReplayed.ok, true);
  if (!historyReplayed.ok) return;
  assert.equal(historyReplayed.chat.totalMessageCount, 201);
  assert.equal(historyReplayed.chat.windowHasNewer, true);
});
