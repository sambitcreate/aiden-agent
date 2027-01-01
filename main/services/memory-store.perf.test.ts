import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import test, { type TestContext } from "node:test";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import { memoryMetadataForChat } from "./memory-context.js";
import { MemoryStore, type MemoryScope } from "./memory-store.js";
import type { Chat } from "./types.js";

/**
 * Timing budgets for MemoryStore incremental metadata diffing and indexed source-chat deletion.
 * Run it alone: `npm run test:memory:perf`.
 * It is deliberately not part of `npm test`, so parallel CPU contention cannot make it flaky.
 *
 * `MemoryStore` uses `PRAGMA synchronous = NORMAL` under WAL mode, offloads
 * `memory_documents_fts` writes to a background `worker_threads` indexer via
 * `memory_documents_fts_queue`, and applies private `0o600` modes once on
 * file/WAL creation, so these budgets measure end-to-end main-thread commit
 * latency directly.
 */
const DELETE_SOURCE_CHAT_BUDGET_MS = 2;
const INCREMENTAL_APPEND_BUDGET_MS = 5;
const LARGE_MESSAGE_METADATA_BUDGET_MS = 2;
const METADATA_CACHE_RETAINED_HEAP_BUDGET_BYTES = 16 * 1024 * 1024;

const workspace: MemoryScope = { kind: "workspace", id: "workspace-perf" };

function median(values: readonly number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)]!;
}

async function fixture(t: TestContext, now: number | (() => number) = 1_000) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-memory-perf-"));
  const storeDir = path.join(root, "store");
  const store = new MemoryStore({
    root: () => storeDir,
    now: () => (typeof now === "number" ? now : now()),
  });
  t.after(async () => {
    await store.close();
    await rm(root, { recursive: true, force: true });
  });
  return { root, store };
}

test("deleteSourceChat finishes under 2 ms median over a 4,000-document workspace", async (t) => {
  const { store } = await fixture(t);
  for (let c = 0; c < 4; c += 1) {
    await store.replaceChatMetadata(
      workspace,
      `bulk-chat-${c}`,
      Array.from({ length: 1_000 }, (_, i) => ({
        id: `bulk-${c}-${i}`,
        kind: "transcript" as const,
        text: `Workspace history chat ${c} entry ${i}.`,
        chatId: `bulk-chat-${c}`,
        sourceId: `m-${i}`,
        createdAt: 1_000 + i,
      })),
    );
  }
  for (let i = 0; i < 200; i += 1) {
    const base = await store.put({
      id: `fact-base-${i}`,
      scope: workspace,
      text: `Baseline durable fact number ${i}.`,
      provenance: { kind: "chat_message", chatId: `bulk-chat-${i % 4}`, messageId: `m-${i}` },
    });
    if (i % 5 === 0) {
      await store.put({
        id: `fact-sup-${i}`,
        scope: workspace,
        text: `Updated durable fact number ${i}.`,
        provenance: { kind: "user_edit", sourceId: "editor" },
        supersedesId: base.id,
      });
    }
  }

  const durations: number[] = [];
  for (let i = 0; i < 15; i += 1) {
    const targetChat = `ephemeral-del-${i}`;
    await store.replaceChatMetadata(
      workspace,
      targetChat,
      Array.from({ length: 20 }, (_, d) => ({
        id: `${targetChat}-${d}`,
        kind: "transcript" as const,
        text: `Disposable transcript item ${d} in ${targetChat}.`,
        chatId: targetChat,
        sourceId: `m-${d}`,
        createdAt: 5_000 + d,
      })),
    );
    await store.put({
      id: `fact-${targetChat}`,
      scope: workspace,
      text: `Fact sourced from ${targetChat}.`,
      provenance: { kind: "chat_message", chatId: targetChat, messageId: "m-0" },
    });
    const start = performance.now();
    const deletedFacts = await store.deleteSourceChat(targetChat);
    durations.push(performance.now() - start);
    assert.equal(deletedFacts, 1);
  }
  const medianMs = median(durations);
  assert.ok(
    medianMs < DELETE_SOURCE_CHAT_BUDGET_MS,
    `expected deleteSourceChat median < ${DELETE_SOURCE_CHAT_BUDGET_MS} ms, recorded ${medianMs.toFixed(3)} ms`,
  );
});

test("appending 1 message to a 1,000-message chat over a 4,000-document workspace runs under 5 ms median", async (t) => {
  const { store } = await fixture(t);
  for (let c = 0; c < 4; c += 1) {
    await store.replaceChatMetadata(
      workspace,
      `workspace-chat-${c}`,
      Array.from({ length: 1_000 }, (_, i) => ({
        id: `ws-${c}-doc-${i}`,
        kind: "transcript" as const,
        text: `Historical workspace conversation ${c} turn ${i} covering architecture.`,
        chatId: `workspace-chat-${c}`,
        sourceId: `m-${i}`,
        createdAt: 1_000 + c * 1_000 + i,
      })),
    );
  }
  const messages: Chat["messages"] = Array.from({ length: 1_000 }, (_, i) => ({
    id: `active-msg-${i}`,
    role: i % 2 === 0 ? "user" : "assistant",
    content: `Active conversation turn ${i} discussing release milestones and verification.`,
    createdAt: 10_000 + i,
  }));
  const activeChat: Chat = {
    id: "active-long-chat",
    title: "Long Chat",
    workspaceId: workspace.id,
    messages,
    createdAt: 10_000,
    updatedAt: 11_000,
  };
  await store.replaceChatMetadata(workspace, activeChat.id, memoryMetadataForChat(activeChat));

  const appendDurations: number[] = [];
  for (let turn = 0; turn < 15; turn += 1) {
    messages.push({
      id: `active-msg-${1_000 + turn}`,
      role: turn % 2 === 0 ? "user" : "assistant",
      content: `Follow-up prompt ${turn} extending the 1,000-message workspace conversation.`,
      createdAt: 20_000 + turn,
    });
    const start = performance.now();
    const metadata = memoryMetadataForChat(activeChat);
    await store.replaceChatMetadata(workspace, activeChat.id, metadata);
    appendDurations.push(performance.now() - start);
  }
  const medianMs = median(appendDurations);
  assert.ok(
    medianMs < INCREMENTAL_APPEND_BUDGET_MS,
    `expected 1-message append median < ${INCREMENTAL_APPEND_BUDGET_MS} ms, recorded ${medianMs.toFixed(3)} ms`,
  );
});

test("memoryMetadataForChat projects 4 MiB messages under 2 ms median without O(L) prefix allocation", () => {
  const payload = `${"A".repeat(4 * 1024 * 1024)}🚀end`;
  const chats: Chat[] = Array.from({ length: 10 }, (_, i) => {
    const content = `turn-${i}: ${payload}`;
    // Flatten the ConsString before timing so the measurement reflects flat IPC/JSON strings.
    void content.charCodeAt(content.length - 1);
    return {
      id: `large-4mb-chat-${i}`,
      title: "Large",
      workspaceId: workspace.id,
      createdAt: 1_000,
      updatedAt: 2_000,
      messages: [{ id: `large-msg-${i}`, role: "user", content, createdAt: 1_000 + i }],
    };
  });

  const durations: number[] = [];
  for (let i = 0; i < chats.length; i += 1) {
    const start = performance.now();
    const docs = memoryMetadataForChat(chats[i]!);
    durations.push(performance.now() - start);
    assert.equal(docs.length, 1);
    assert.equal(docs[0]?.text.length, 512);
    assert.ok(docs[0]?.text.startsWith(`turn-${i}: `));
  }
  const medianMs = median(durations);
  assert.ok(
    medianMs < LARGE_MESSAGE_METADATA_BUDGET_MS,
    `expected 4 MiB message projection median < ${LARGE_MESSAGE_METADATA_BUDGET_MS} ms, recorded ${medianMs.toFixed(3)} ms`,
  );
});

test("memoryMetadataForChat bounds retained heap across 64 large chats (256 MiB raw content)", () => {
  setFlagsFromString("--expose-gc");
  const gc = runInNewContext("gc") as () => void;

  const makeChat = (chatIdx: number, msgCount: number, charsPerMsg: number): Chat => {
    const messages: Chat["messages"] = [];
    for (let i = 0; i < msgCount; i += 1) {
      const prefix = `Chat ${chatIdx} message ${i} discussing architecture and deployment. `;
      const filler = `line-${chatIdx}-${i}-0123456789abcdef0123456789abcdef0123456789abcdef\n`;
      const repeatCount = Math.max(1, Math.ceil((charsPerMsg - prefix.length) / filler.length));
      const content = (prefix + filler.repeat(repeatCount)).slice(0, charsPerMsg);
      messages.push({
        id: `perf-c${chatIdx}-m${i}`,
        role: i % 2 === 0 ? "user" : "assistant",
        content,
        createdAt: 1_700_000_000_000 + chatIdx * 10_000 + i,
      });
    }
    return {
      id: `perf-heap-chat-${chatIdx}`,
      title: `Heap Chat ${chatIdx}`,
      workspaceId: workspace.id,
      messages,
      createdAt: 1_700_000_000_000 + chatIdx * 10_000,
      updatedAt: 1_700_000_000_000 + chatIdx * 10_000 + msgCount,
    };
  };

  // Prime JIT and flush earlier test chats out of the cache.
  for (let i = 0; i < 64; i += 1) {
    memoryMetadataForChat(makeChat(10_000 + i, 1, 16));
  }
  gc();
  gc();
  const baselineHeap = process.memoryUsage().heapUsed;

  // 64 chats x 100 messages x 40 KiB = 256 MiB raw content; drop every Chat immediately.
  for (let c = 0; c < 64; c += 1) {
    memoryMetadataForChat(makeChat(c, 100, 40 * 1024));
  }
  gc();
  gc();
  const retainedAfterLargeChats = process.memoryUsage().heapUsed - baselineHeap;
  assert.ok(
    retainedAfterLargeChats < METADATA_CACHE_RETAINED_HEAP_BUDGET_BYTES,
    `expected retained heap delta < ${(METADATA_CACHE_RETAINED_HEAP_BUDGET_BYTES / (1024 * 1024)).toFixed(1)} MiB after 256 MiB of chats, recorded ${(retainedAfterLargeChats / (1024 * 1024)).toFixed(2)} MiB`,
  );

  // Single chat with 6,000 messages exceeding the 4 MiB cache budget must also stay bounded.
  memoryMetadataForChat(makeChat(99_999, 6_000, 1_024));
  gc();
  gc();
  const retainedAfterHugeSingleChat = process.memoryUsage().heapUsed - baselineHeap;
  assert.ok(
    retainedAfterHugeSingleChat < METADATA_CACHE_RETAINED_HEAP_BUDGET_BYTES,
    `expected retained heap delta < ${(METADATA_CACHE_RETAINED_HEAP_BUDGET_BYTES / (1024 * 1024)).toFixed(1)} MiB after 6,000-message chat, recorded ${(retainedAfterHugeSingleChat / (1024 * 1024)).toFixed(2)} MiB`,
  );
});
