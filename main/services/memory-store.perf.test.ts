import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { DatabaseSync } from "node:sqlite";
import test, { type TestContext } from "node:test";
import { memoryMetadataForChat } from "./memory-context.js";
import { MemoryStore, type MemoryScope } from "./memory-store.js";
import type { Chat } from "./types.js";

/**
 * Timing budgets for MemoryStore incremental metadata diffing and indexed source-chat deletion.
 * Run it alone: `npm run test:memory:perf`.
 * It is deliberately not part of `npm test`, so parallel CPU contention cannot make it flaky.
 *
 * Because `MemoryStore` keeps `PRAGMA synchronous = FULL` under WAL mode to preserve power-loss
 * durability for owner-approved `memory_facts`, every `COMMIT` executes a hardware `fdatasync` /
 * `F_FULLFSYNC`. Standalone `DatabaseSync` probes in a sibling directory measure only the raw
 * single-page WAL sync delta (`synchronous = FULL` minus `synchronous = NORMAL` on a 1-row
 * integer table, with zero `MemoryStore`, validation, diff, FTS, or `chmod` work) so all
 * non-sync product work performed by each measured target counts toward its stated budget.
 */
const DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS = 2;
const INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS = 5;

const workspace: MemoryScope = { kind: "workspace", id: "workspace-perf" };

function median(values: readonly number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)]!;
}

interface WalSyncProbe {
  sample(): { normalMs: number; fullMs: number };
  close(): void;
}

function openSyncProbeHandle(file: string, syncMode: "NORMAL" | "FULL") {
  const database = new DatabaseSync(file);
  database.exec(`
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = ${syncMode};
    CREATE TABLE sync_probe (id INTEGER PRIMARY KEY, tick INTEGER NOT NULL);
    INSERT INTO sync_probe (id, tick) VALUES (1, 0);
  `);
  const update = database.prepare("UPDATE sync_probe SET tick = ? WHERE id = 1");
  let tick = 1;
  const commitOnce = (): number => {
    tick += 1;
    const start = performance.now();
    database.exec("BEGIN IMMEDIATE");
    update.run(tick);
    database.exec("COMMIT");
    return performance.now() - start;
  };
  // Warm up WAL and SHM allocation before timed samples.
  commitOnce();
  commitOnce();
  return { commitOnce, close: () => database.close() };
}

function createWalSyncProbe(probeDir: string): WalSyncProbe {
  const normal = openSyncProbeHandle(path.join(probeDir, "wal-sync-normal.sqlite"), "NORMAL");
  const full = openSyncProbeHandle(path.join(probeDir, "wal-sync-full.sqlite"), "FULL");
  return {
    sample() {
      return {
        normalMs: normal.commitOnce(),
        fullMs: full.commitOnce(),
      };
    },
    close() {
      normal.close();
      full.close();
    },
  };
}

async function fixture(t: TestContext, now: number | (() => number) = 1_000) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-memory-perf-"));
  const storeDir = path.join(root, "store");
  const probeDir = path.join(root, "probe");
  await mkdir(probeDir, { recursive: true, mode: 0o700 });
  const probe = createWalSyncProbe(probeDir);
  const store = new MemoryStore({
    root: () => storeDir,
    now: () => (typeof now === "number" ? now : now()),
  });
  t.after(async () => {
    probe.close();
    await store.close();
    await rm(root, { recursive: true, force: true });
  });
  return { root, store, probe };
}

test("deleteSourceChat finishes under 2 ms ex-sync median over a 4,000-document workspace", async (t) => {
  const { store, probe } = await fixture(t);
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
  const normalSyncSamples: number[] = [];
  const fullSyncSamples: number[] = [];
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
    const syncSample = probe.sample();
    normalSyncSamples.push(syncSample.normalMs);
    fullSyncSamples.push(syncSample.fullMs);
    const start = performance.now();
    const deletedFacts = await store.deleteSourceChat(targetChat);
    durations.push(performance.now() - start);
    assert.equal(deletedFacts, 1);
  }
  const medianMs = median(durations);
  const walSyncMedianMs = Math.max(0, median(fullSyncSamples) - median(normalSyncSamples));
  const exSyncMedianMs = medianMs - walSyncMedianMs;
  assert.ok(
    exSyncMedianMs < DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS,
    `expected deleteSourceChat ex-sync median < ${DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS} ms (WAL sync delta ${walSyncMedianMs.toFixed(3)} ms), recorded ${medianMs.toFixed(3)} ms (${exSyncMedianMs.toFixed(3)} ms ex-sync)`,
  );
});

test("appending 1 message to a 1,000-message chat over a 4,000-document workspace runs under 5 ms ex-sync median", async (t) => {
  const { store, probe } = await fixture(t);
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
  const normalSyncSamples: number[] = [];
  const fullSyncSamples: number[] = [];
  for (let turn = 0; turn < 15; turn += 1) {
    messages.push({
      id: `active-msg-${1_000 + turn}`,
      role: turn % 2 === 0 ? "user" : "assistant",
      content: `Follow-up prompt ${turn} extending the 1,000-message workspace conversation.`,
      createdAt: 20_000 + turn,
    });
    const syncSample = probe.sample();
    normalSyncSamples.push(syncSample.normalMs);
    fullSyncSamples.push(syncSample.fullMs);
    const start = performance.now();
    const metadata = memoryMetadataForChat(activeChat);
    await store.replaceChatMetadata(workspace, activeChat.id, metadata);
    appendDurations.push(performance.now() - start);
  }
  const medianMs = median(appendDurations);
  const walSyncMedianMs = Math.max(0, median(fullSyncSamples) - median(normalSyncSamples));
  const exSyncMedianMs = medianMs - walSyncMedianMs;
  assert.ok(
    exSyncMedianMs < INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS,
    `expected 1-message append ex-sync median < ${INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS} ms (WAL sync delta ${walSyncMedianMs.toFixed(3)} ms), recorded ${medianMs.toFixed(3)} ms (${exSyncMedianMs.toFixed(3)} ms ex-sync)`,
  );
});
