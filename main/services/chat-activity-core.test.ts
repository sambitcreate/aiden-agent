import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { ChatActivityRegistry } from "./chat-activity-core.js";

test("chat activity publishes only visible per-chat transitions", () => {
  const snapshots: ReturnType<ChatActivityRegistry["snapshot"]>[] = [];
  const registry = new ChatActivityRegistry((snapshot) => snapshots.push(snapshot));

  registry.begin("stream-a", "chat-a");
  registry.begin("stream-a", "chat-a");
  registry.begin("stream-b", "chat-a");
  registry.settle("stream-a");
  registry.settle("missing");

  assert.deepEqual(snapshots, [{ revision: 1, activeChatIds: ["chat-a"] }]);
  assert.deepEqual(registry.snapshot(), { revision: 1, activeChatIds: ["chat-a"] });

  registry.settle("stream-b");
  assert.deepEqual(snapshots[snapshots.length - 1], { revision: 2, activeChatIds: [] });
});

test("reusing a stream id settles its old chat before activating the new chat", () => {
  const snapshots: ReturnType<ChatActivityRegistry["snapshot"]>[] = [];
  const registry = new ChatActivityRegistry((snapshot) => snapshots.push(snapshot));

  registry.begin("stream-a", "chat-a");
  registry.begin("stream-a", "chat-b");

  assert.deepEqual(snapshots, [
    { revision: 1, activeChatIds: ["chat-a"] },
    { revision: 2, activeChatIds: [] },
    { revision: 3, activeChatIds: ["chat-b"] },
  ]);
});

test("activity snapshots never silently omit concurrently active chats", () => {
  const registry = new ChatActivityRegistry(() => undefined);

  for (let index = 0; index < 257; index += 1) {
    registry.begin(`stream-${index}`, `chat-${index}`);
  }

  const snapshot = registry.snapshot();
  assert.equal(snapshot.activeChatIds.length, 257);
  assert.equal(snapshot.activeChatIds[256], "chat-256");
});

test("generation ownership wires activity start, settlement, and reload snapshot", () => {
  const llm = readFileSync(new URL("./llm-client.ts", import.meta.url), "utf8");
  const handlers = readFileSync(new URL("../handlers/chats-read.ts", import.meta.url), "utf8");
  const settlement = llm.slice(
    llm.indexOf("function broadcastChatSettled"),
    llm.indexOf("function ownerForStream"),
  );

  assert.match(
    llm,
    /initializing\.set\(streamId, initialization\);\s*chatActivityRegistry\.begin\(streamId, params\.chatId\);/u,
  );
  assert.match(settlement, /chatActivityRegistry\.settle\(streamId\);/u);
  assert.match(settlement, /ipcMain\.broadcast\("chats:settled"/u);
  assert.match(
    handlers,
    /"chats:activitySnapshot": \{\s*decode: noArgs,\s*handle: \(\) => chatActivityRegistry\.snapshot\(\),?\s*\}/u,
  );
});

test("attention prompts project to chat row signals and clear on answer or settle", () => {
  const snapshots: ReturnType<ChatActivityRegistry["snapshot"]>[] = [];
  const registry = new ChatActivityRegistry((snapshot) => snapshots.push(snapshot));

  registry.begin("stream-a", "chat-a");
  registry.requestAttention("approval-1", "stream-a", "approval");
  registry.requestAttention("approval-2", "stream-a", "approval");
  registry.requestAttention("question-1", "stream-a", "input");
  assert.deepEqual(registry.snapshot().approvalChatIds, ["chat-a"]);
  assert.deepEqual(registry.snapshot().inputChatIds, ["chat-a"]);
  // A second approval in an already-flagged chat is not a visible change.
  assert.equal(snapshots.length, 3);

  registry.resolveAttention("approval-1");
  assert.deepEqual(registry.snapshot().approvalChatIds, ["chat-a"]);
  registry.resolveAttention("approval-2");
  assert.equal(registry.snapshot().approvalChatIds, undefined);

  // Settling withdraws anything the stream still holds.
  registry.settle("stream-a");
  assert.deepEqual(registry.snapshot().activeChatIds, []);
  assert.equal(registry.snapshot().inputChatIds, undefined);
  const revisions = snapshots.map((snapshot) => snapshot.revision);
  assert.deepEqual(
    revisions,
    [...revisions].sort((a, b) => a - b),
  );
});

test("prompts from streams the registry does not own are ignored", () => {
  const snapshots: ReturnType<ChatActivityRegistry["snapshot"]>[] = [];
  const registry = new ChatActivityRegistry((snapshot) => snapshots.push(snapshot));
  registry.requestAttention("approval-1", "child-stream", "approval");
  registry.resolveAttention("unknown");
  assert.deepEqual(snapshots, []);
  assert.deepEqual(registry.snapshot(), { revision: 0, activeChatIds: [] });
});

test("touch publishes a new revision with the same chats, so listeners reread", () => {
  const snapshots: ReturnType<ChatActivityRegistry["snapshot"]>[] = [];
  const registry = new ChatActivityRegistry((snapshot) => snapshots.push(snapshot));
  registry.begin("stream-a", "chat-a");
  registry.touch();
  assert.equal(snapshots.length, 2);
  assert.equal(snapshots[1]!.revision, snapshots[0]!.revision + 1);
  assert.deepEqual(snapshots[1]!.activeChatIds, ["chat-a"]);
});

test("background subagents report backgroundSubagentChatIds separately from activeChatIds and clear on settle or chat delete", () => {
  const snapshots: ReturnType<ChatActivityRegistry["snapshot"]>[] = [];
  const registry = new ChatActivityRegistry((snapshot) => snapshots.push(snapshot));

  registry.beginBackgroundSubagent("run-1", "chat-bg");
  registry.beginBackgroundSubagent("run-2", "chat-bg");
  // Second background run in same chat does not emit a redundant snapshot.
  assert.equal(snapshots.length, 1);
  assert.deepEqual(registry.snapshot().activeChatIds, []);
  assert.deepEqual(registry.snapshot().backgroundSubagentChatIds, ["chat-bg"]);

  registry.settleBackgroundSubagent("run-1");
  assert.equal(snapshots.length, 1);
  assert.deepEqual(registry.snapshot().backgroundSubagentChatIds, ["chat-bg"]);

  registry.settleBackgroundSubagent("run-2");
  assert.equal(snapshots.length, 2);
  assert.equal(registry.snapshot().backgroundSubagentChatIds, undefined);

  registry.beginBackgroundSubagent("run-3", "chat-bg");
  registry.settleBackgroundSubagentsForChat("chat-bg");
  assert.equal(registry.snapshot().backgroundSubagentChatIds, undefined);
});

test("background subagent attention projects into approvalChatIds and inputChatIds and auto-cleans on settle", () => {
  const snapshots: ReturnType<ChatActivityRegistry["snapshot"]>[] = [];
  const registry = new ChatActivityRegistry((snapshot) => snapshots.push(snapshot));

  registry.beginBackgroundSubagent("run-q1", "chat-bg");
  registry.requestBackgroundAttention("esc-1", "run-q1", "chat-bg", "input");
  assert.deepEqual(registry.snapshot().inputChatIds, ["chat-bg"]);
  assert.equal(registry.snapshot().approvalChatIds, undefined);

  registry.requestBackgroundAttention("app-1", "run-q1", "chat-bg", "approval");
  assert.deepEqual(registry.snapshot().approvalChatIds, ["chat-bg"]);
  assert.deepEqual(registry.snapshot().inputChatIds, ["chat-bg"]);

  registry.resolveBackgroundAttention("esc-1");
  assert.equal(registry.snapshot().inputChatIds, undefined);
  assert.deepEqual(registry.snapshot().approvalChatIds, ["chat-bg"]);

  // Settling the run clears any remaining background attention entries for that run.
  registry.settleBackgroundSubagent("run-q1");
  assert.equal(registry.snapshot().approvalChatIds, undefined);
  assert.equal(registry.snapshot().backgroundSubagentChatIds, undefined);

  // Settling a chat clears all background attention for every run in that chat.
  registry.beginBackgroundSubagent("run-q2", "chat-bg-2");
  registry.requestBackgroundAttention("esc-2", "run-q2", "chat-bg-2", "input");
  assert.deepEqual(registry.snapshot().inputChatIds, ["chat-bg-2"]);
  registry.settleBackgroundSubagentsForChat("chat-bg-2");
  assert.equal(registry.snapshot().inputChatIds, undefined);
});
