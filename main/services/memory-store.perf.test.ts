import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import test, { type TestContext } from "node:test";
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
